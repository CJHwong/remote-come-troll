use crate::{
    config::Config,
    connect::Connect,
    discovery::{Discovery, Session},
    enrollment::Invite,
    error::{ApiError, Result},
    files, terminal,
    transcripts::Store,
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use qrcode::{QrCode, render::svg};
use rust_embed::RustEmbed;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, watch};
use tower_http::compression::CompressionLayer;

#[derive(RustEmbed)]
#[folder = "web/assets/"]
struct Assets;
pub struct Sharing {
    pub connect: Connect,
    invite: Option<Invite>,
}
impl Sharing {
    pub fn new(connect: Connect) -> Self {
        Self {
            connect,
            invite: None,
        }
    }
    pub async fn reconfigure(
        &mut self,
        old: &Config,
        next: &Config,
        allowed: bool,
    ) -> std::result::Result<(), String> {
        if old.connect == next.connect {
            return Ok(());
        }
        let running = self.connect.running();
        let desired = allowed
            && if old.connect.enabled != next.connect.enabled {
                next.connect.enabled
            } else {
                running
            };
        let mut replacement = Connect::new(next, allowed);
        if desired {
            replacement.preflight_start().await.map_err(|e| e.message)?;
        }
        if running {
            self.connect.stop().await.map_err(|e| e.message)?;
        }
        if desired && let Err(e) = replacement.start().await {
            if running && let Err(restore) = self.connect.start().await {
                return Err(format!(
                    "{}; previous remote access could not restart: {}",
                    e.message, restore.message
                ));
            }
            return Err(e.message);
        }
        self.connect = replacement;
        self.invite = None;
        Ok(())
    }
    fn info(&mut self) -> Value {
        let v = self
            .invite
            .as_ref()
            .map(|i| i.info())
            .unwrap_or_else(|| json!({"state":"idle"}));
        if v["state"] == "expired" {
            self.invite = None;
            json!({"state":"idle"})
        } else {
            v
        }
    }
    async fn permitted(&mut self) -> Result<()> {
        let s = self.connect.status().await;
        if s["enabled"] != true {
            return Err(ApiError::new(
                403,
                "pairing_disabled",
                "Pairing is disabled by --no-connect.",
            ));
        }
        if s["running"] == true {
            return Err(ApiError::new(
                403,
                "pairing_disabled",
                "Turn off remote access before pairing a phone.",
            ));
        }
        Ok(())
    }
}
pub struct Runtime {
    pub config: Config,
    pub discovery: Discovery,
}
pub struct App {
    pub runtime: watch::Sender<Arc<Runtime>>,
    pub config_error: watch::Sender<String>,
    pub transcripts: Store,
    pub sharing: Mutex<Sharing>,
    pub stop: watch::Receiver<bool>,
}
type Shared = Arc<App>;
type Q = HashMap<String, String>;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn integer(v: Option<&String>) -> i64 {
    v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0).max(0)
}
fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Err(ApiError::new(404, "", "unknown session"))
    } else {
        Ok(())
    }
}
fn object(body: &Bytes) -> Result<Value> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|_| ApiError::new(400, "", "the request body must be JSON"))?;
    if !v.is_object() {
        return Err(ApiError::new(400, "", "the request body must be an object"));
    }
    Ok(v)
}
impl App {
    async fn snapshot(&self, id: &str, after: i64, since: i64) -> Value {
        let runtime = self.runtime.borrow().clone();
        let sessions = runtime.discovery.sessions(false).await;
        self.transcripts
            .prune(&sessions.iter().map(|s| s.session_id.clone()).collect());
        let selected = if let Some(s) = sessions.iter().find(|s| s.session_id == id) {
            self.selected(s, after, since, &runtime.config).await
        } else {
            Value::Null
        };
        let mut v = runtime.discovery.diagnostics().await;
        v["configError"] = json!(self.config_error.borrow().as_str());
        v["sessions"] = Value::Array(sessions.iter().map(Session::public).collect());
        v["selected"] = selected;
        v["serverTime"] = json!(now());
        v
    }
    async fn selected(&self, s: &Session, after: i64, since: i64, config: &Config) -> Value {
        let mut v = json!({"id":s.session_id,"runtime":s.runtime,"title":s.title,"status":s.status,"statusDetail":s.status_detail,"dotState":s.dot(),"needsInput":s.needs_input,"cwd":s.cwd,"paneId":s.pane_id,"tmuxTarget":s.tmux_target,"host":s.host,"hasTranscript":!s.transcript_path.is_empty(),"messages":[],"toolUpdates":[],"reset":false,"nextSeq":0,"earliestSeq":0,"titleFromTranscript":""});
        let limit = if s.host == "Local" {
            0.5
        } else {
            config.agents.transcript_idle_interval
        };
        if let Some(mut data) = self
            .transcripts
            .snapshot(
                s,
                after,
                since,
                s.status == "busy",
                Duration::from_secs_f64(limit),
            )
            .await
        {
            if let Some(title) = data.as_object_mut().and_then(|d| d.remove("title")) {
                if title.as_str().is_some_and(|t| !t.is_empty()) {
                    v["title"] = title.clone()
                }
                v["titleFromTranscript"] = title
            }
            if let Some(d) = data.as_object() {
                v.as_object_mut().unwrap().extend(d.clone())
            }
        }
        v
    }
}
impl Runtime {
    async fn find(&self, id: &str, status: u16) -> Result<Session> {
        self.discovery
            .find(id, false)
            .await
            .ok_or_else(|| ApiError::new(status, "stale", "this session is no longer live"))
    }
}
async fn state(State(a): State<Shared>, Query(q): Query<Q>) -> Json<Value> {
    Json(
        a.snapshot(
            q.get("session").map_or("", String::as_str),
            integer(q.get("after")),
            integer(q.get("since")),
        )
        .await,
    )
}
async fn events(State(a): State<Shared>, Query(q): Query<Q>, headers: HeaderMap) -> Response {
    let id = q.get("session").cloned().unwrap_or_default();
    let (mut after, mut since) = (integer(q.get("after")), integer(q.get("since")));
    if let Some(s) = headers.get("last-event-id").and_then(|v| v.to_str().ok()) {
        let mut n = s.splitn(2, ':');
        if let Some(v) = n.next().and_then(|s| s.parse::<i64>().ok()) {
            after = v.max(0)
        }
        if let Some(v) = n.next().and_then(|s| s.parse::<i64>().ok()) {
            since = v.max(0)
        }
    }
    let once = q.get("once").is_some_and(|s| s == "1");
    let mut stop = a.stop.clone();
    let stream = async_stream::stream! {
       let mut previous=None;
       loop{
        let mut data=tokio::select!{_=stop.changed()=>break,v=a.snapshot(&id,after,since)=>v};
        since=data.as_object_mut().unwrap().remove("serverTime").and_then(|v|v.as_i64()).unwrap_or(since);
        after=data["selected"]["nextSeq"].as_i64().unwrap_or(after);
        if previous.as_ref()!=Some(&data){
           previous=Some(data.clone());data["serverTime"]=json!(since);
           yield Ok::<Event,Infallible>(Event::default().event("state").id(format!("{after}:{since}")).data(data.to_string()));
           if once{break}
        }
        tokio::select!{_=stop.changed()=>break,_=tokio::time::sleep(Duration::from_millis(500))=>{}}
       }
    };
    (
        [("x-accel-buffering", "no")],
        Sse::new(stream).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("ping"),
        ),
    )
        .into_response()
}
async fn session_get(
    State(a): State<Shared>,
    Path((id, action)): Path<(String, String)>,
    Query(q): Query<Q>,
) -> Result<Json<Value>> {
    validate_id(&id)?;
    let runtime = a.runtime.borrow().clone();
    let v = match action.as_str() {
        "screen" => terminal::screen(&runtime.config, &runtime.discovery, &id).await?,
        "file" => {
            let p = q
                .get("path")
                .filter(|p| !p.is_empty())
                .ok_or_else(|| ApiError::new(400, "path", "path is required"))?;
            files::read(&runtime.config, &runtime.find(&id, 404).await?, p).await?
        }
        "earlier" => {
            let limit = integer(q.get("limit"));
            a.transcripts
                .earlier(
                    &runtime.find(&id, 409).await?,
                    integer(q.get("before")),
                    if limit == 0 {
                        200
                    } else {
                        limit.min(400) as usize
                    },
                )
                .await
                .ok_or_else(|| ApiError::new(409, "transcript", "this session has no transcript"))?
        }
        _ if action.starts_with("tasks/") && action.ends_with("/output") => {
            let task = action
                .strip_prefix("tasks/")
                .unwrap()
                .strip_suffix("/output")
                .unwrap_or("");
            if task.is_empty()
                || task.len() > 64
                || !task
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(ApiError::new(404, "task", "unknown task"));
            }
            let s = runtime.find(&id, 409).await?;
            a.transcripts
                .task_output(&s, task)
                .await
                .ok_or_else(|| ApiError::new(404, "task", "the task output is not available"))?
        }
        _ => return Err(ApiError::new(404, "", "unknown session operation")),
    };
    Ok(Json(v))
}
async fn session_post(
    State(a): State<Shared>,
    Path((id, action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>> {
    validate_id(&id)?;
    let runtime = a.runtime.borrow().clone();
    let v = object(&body)?;
    let result = match action.as_str() {
        "messages" => {
            for key in ["expectedHost", "expectedPaneId"] {
                if !v[key].is_null() && !v[key].is_string() {
                    return Err(ApiError::new(409, "stale", "Invalid selected session."));
                }
            }
            terminal::send(
                &runtime.config,
                &runtime.discovery,
                &id,
                v["text"]
                    .as_str()
                    .ok_or_else(|| ApiError::new(400, "", "text must be a string"))?,
                v["expectedHost"].as_str(),
                v["expectedPaneId"].as_str(),
            )
            .await?
        }
        "keys" | "input" => {
            let target = match (v.get("expectedHost"), v.get("expectedPaneId")) {
                (None, None) if action == "keys" => None,
                (Some(Value::String(h)), Some(Value::String(p)))
                    if !h.is_empty() && !p.is_empty() =>
                {
                    Some((h.as_str(), p.as_str()))
                }
                _ => return Err(ApiError::new(409, "stale", "Invalid terminal target.")),
            };
            if target.is_some()
                && !headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split(';').next())
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
            {
                return Err(ApiError::new(
                    415,
                    "content_type",
                    "Terminal input requires application/json.",
                ));
            }
            if action == "input" {
                terminal::input(
                    &runtime.config,
                    &runtime.discovery,
                    &id,
                    v["kind"].as_str().unwrap_or(""),
                    v["text"]
                        .as_str()
                        .ok_or_else(|| ApiError::new(400, "input", "text must be a string"))?,
                    target
                        .ok_or_else(|| ApiError::new(409, "stale", "Invalid terminal target."))?,
                )
                .await?
            } else {
                terminal::keys(
                    &runtime.config,
                    &runtime.discovery,
                    &id,
                    v["key"]
                        .as_str()
                        .ok_or_else(|| ApiError::new(400, "key", "key must be a string"))?,
                    target,
                )
                .await?
            }
        }
        "files/exist" => {
            let paths: Vec<String> = serde_json::from_value(v["paths"].clone())
                .map_err(|_| ApiError::new(400, "paths", "paths must be a list of strings"))?;
            if paths.len() > 300 || paths.iter().any(|p| p.chars().count() > 1000) {
                return Err(ApiError::new(400, "paths", "too many or oversized paths"));
            }
            files::exist(&runtime.config, &runtime.find(&id, 404).await?, &paths).await?
        }
        _ => return Err(ApiError::new(404, "", "unknown session operation")),
    };
    Ok(Json(result))
}
fn operator(h: &HeaderMap, addr: SocketAddr, local: bool) -> Result<()> {
    let host = h.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    let mut origins = h.get_all("origin").iter();
    if let Some(origin) = origins.next()
        && (origins.next().is_some() || origin.to_str().unwrap_or("") != format!("http://{host}"))
    {
        return Err(ApiError::new(
            403,
            "origin",
            "Connect controls require a same-origin request.",
        ));
    }
    if local {
        let host = host.parse::<axum::http::uri::Authority>().ok();
        if !addr.ip().is_loopback()
            || !host.is_some_and(|h| matches!(h.host(), "127.0.0.1" | "localhost" | "[::1]"))
            || ["forwarded", "x-forwarded-for", "x-forwarded-host"]
                .iter()
                .any(|k| h.contains_key(*k))
            || h.get("sec-fetch-site").is_some_and(|v| v == "cross-site")
        {
            return Err(ApiError::new(
                403,
                "pairing_local",
                "Open pairing on this computer.",
            ));
        }
    }
    Ok(())
}
fn qr(data: &str) -> Result<Response> {
    let code = QrCode::new(data.as_bytes())
        .map_err(|_| ApiError::new(500, "qr", "could not render pairing QR"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (
                header::HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ],
        code.render::<svg::Color>().build(),
    )
        .into_response())
}
async fn pair(
    State(a): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(op): Path<String>,
    h: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Result<Response> {
    operator(&h, addr, true)?;
    let mut s = a.sharing.lock().await;
    s.permitted().await?;
    let info = s.info();
    match (method.as_str(), op.as_str()) {
        ("GET", "status") => Ok(Json(info).into_response()),
        ("GET", "qr.svg") if info["state"] == "ready" => qr(s.invite.as_ref().unwrap().uri()),
        ("GET", "qr.svg") => Err(ApiError::new(
            404,
            "pairing",
            "No phone invitation is waiting to be scanned.",
        )),
        ("POST", "start") => {
            if info["state"] != "pending" && info["state"] != "ready" {
                s.connect.preflight().await?;
                s.invite = Some(Invite::start().await?)
            }
            Ok(Json(s.info()).into_response())
        }
        ("POST", "cancel") => {
            s.invite = None;
            Ok(Json(s.info()).into_response())
        }
        ("POST", "approve") => {
            let data = object(&body)?;
            let id = data["requestId"].as_str().unwrap_or("");
            let key = s
                .invite
                .as_ref()
                .ok_or_else(|| ApiError::new(409, "pairing", "No pending request."))?
                .approval_key(id)?;
            let uri = s.connect.enroll(&key).await?;
            s.invite.as_ref().unwrap().finish(uri);
            Ok(Json(json!({"state":"approved"})).into_response())
        }
        _ => Err(ApiError::new(405, "", "unsupported operation")),
    }
}
async fn connect(
    State(a): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(op): Path<String>,
    h: HeaderMap,
    method: axum::http::Method,
) -> Result<Response> {
    if method == "POST" {
        operator(&h, addr, false)?
    }
    let mut s = a.sharing.lock().await;
    let v = match (method.as_str(), op.as_str()) {
        ("GET", "status") => s.connect.status().await,
        ("GET", "qr.svg") => {
            let v = s.connect.status().await;
            return qr(v["pairUri"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::new(404, "connect", "Remote access is not running"))?);
        }
        ("POST", "stop") => {
            s.invite = None;
            s.connect.stop().await?
        }
        ("POST", "start" | "rotate") => {
            if s.info()["state"]
                .as_str()
                .is_some_and(|v| matches!(v, "ready" | "pending"))
            {
                return Err(ApiError::new(
                    409,
                    "pairing",
                    "Finish or cancel phone pairing first.",
                ));
            }
            if op == "start" {
                s.connect.start().await?
            } else {
                s.invite = None;
                s.connect.rotate().await?
            }
        }
        _ => return Err(ApiError::new(405, "", "unsupported operation")),
    };
    Ok(Json(v).into_response())
}
async fn asset(Path(path): Path<String>) -> Response {
    match Assets::get(&path) {
        Some(f) => (
            [(
                header::CONTENT_TYPE,
                mime_guess::from_path(path)
                    .first_or_octet_stream()
                    .to_string(),
            )],
            f.data.into_owned(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn headers(request: axum::extract::Request<Body>, next: Next) -> Response {
    let mut r = next.run(request).await;
    for (k, v) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self' data:; base-uri 'none'; frame-ancestors 'none'",
        ),
    ] {
        r.headers_mut().insert(
            axum::http::HeaderName::from_static(k),
            axum::http::HeaderValue::from_static(v),
        );
    }
    r
}
pub fn router(a: Shared) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/page.html")) }),
        )
        .route("/static/{*path}", get(asset))
        .route(
            "/api/health",
            get(|State(a): State<Shared>| async move {
                let runtime=a.runtime.borrow();
                Json(json!({"ok":true,"service":"rc-troll","pid":std::process::id(),"host":runtime.config.server.host,
                    "port":runtime.config.server.port,"configError":a.config_error.borrow().as_str()}))
            }),
        )
        .route("/api/state", get(state))
        .route("/api/events", get(events))
        .route(
            "/api/sessions/{id}/{*action}",
            get(session_get).post(session_post),
        )
        .route("/api/connect/{op}", post(connect).get(connect))
        .route("/api/pair/{op}", post(pair).get(pair))
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(headers))
        .with_state(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_local_operator_can_claim_or_approve_devices() {
        let local = "127.0.0.1:12345".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("host", "127.0.0.1:8788".parse().unwrap());
        h.insert("origin", "http://127.0.0.1:8788".parse().unwrap());
        operator(&h, local, true).unwrap();
        for header in ["forwarded", "x-forwarded-host", "x-forwarded-for"] {
            h.insert(header, "127.0.0.1".parse().unwrap());
            assert_eq!(operator(&h, local, true).unwrap_err().status, 403);
            h.remove(header);
        }
        assert_eq!(
            operator(&h, "10.0.0.4:23456".parse().unwrap(), true)
                .unwrap_err()
                .status,
            403
        );
        h.append("origin", "http://other.test".parse().unwrap());
        assert_eq!(operator(&h, local, false).unwrap_err().status, 403);
    }
}
