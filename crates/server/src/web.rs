use crate::{
    config::Config,
    connect::Connect,
    discovery::{Discovery, Session},
    error::{ApiError, Result},
    files, images, terminal,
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
use tower_http::{catch_panic::CatchPanicLayer, compression::CompressionLayer};

#[derive(RustEmbed)]
#[folder = "web/assets/"]
struct Assets;
pub struct Sharing {
    pub connect: Connect,
}
impl Sharing {
    pub fn new(connect: Connect) -> Self {
        Self { connect }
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
        let sessions = runtime.discovery.console_view().await;
        self.transcripts
            .prune(&sessions.iter().map(|s| s.session_id.clone()).collect());
        let selected = if let Some(s) = sessions.iter().find(|s| s.session_id == id) {
            self.selected(s, after, since, &runtime.config).await
        } else {
            Value::Null
        };
        let mut v = runtime.discovery.diagnostics().await;
        v["configError"] = json!(self.config_error.borrow().as_str());
        let rows = sessions.iter().map(Session::public).collect();
        v["sessions"] = Value::Array(rows);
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

const MAX_PASTES: usize = 4;
// Allow the largest configurable message, four compact images and multipart headers.
const ATTACHMENT_LIMIT: usize = images::MAX_COUNT * images::MAX_BYTES + 1_000_000 + 16 * 1024;

// Multipart preserves the order of pasted text and images. The custom header
// prevents third-party HTML forms from submitting a paste through loopback.
async fn attachment_message(
    State(a): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    mut form: axum::extract::Multipart,
) -> Result<Json<Value>> {
    validate_id(&id)?;
    if headers
        .get("x-rc-troll-attachments")
        .and_then(|v| v.to_str().ok())
        != Some("1")
    {
        return Err(ApiError::new(
            403,
            "attachments",
            "Use the message composer to add attachments.",
        ));
    }
    let invalid = || ApiError::new(400, "attachments", "Invalid message attachments.");
    let mut fields = HashMap::new();
    let mut parts = Vec::new();
    let (mut images_seen, mut pastes_seen) = (0, 0);
    while let Some(field) = form.next_field().await.map_err(|_| invalid())? {
        let key = field.name().ok_or_else(invalid)?.to_owned();
        let bytes = field.bytes().await.map_err(|_| invalid())?;
        match key.as_str() {
            "image" if images_seen < images::MAX_COUNT => {
                if bytes.len() > images::MAX_BYTES {
                    return Err(ApiError::new(413, "attachments", "Image exceeds 256 KiB."));
                }
                images_seen += 1;
                parts.push((key, bytes));
            }
            "paste" if pastes_seen < MAX_PASTES => {
                pastes_seen += 1;
                parts.push((key, bytes));
            }
            "text" | "expectedHost" | "expectedPaneId" if !fields.contains_key(&key) => {
                fields.insert(
                    key,
                    String::from_utf8(bytes.to_vec()).map_err(|_| invalid())?,
                );
            }
            _ => return Err(invalid()),
        }
    }
    let get = |key: &str| fields.get(key).map(String::as_str).ok_or_else(invalid);
    let (text, host, pane) = (get("text")?, get("expectedHost")?, get("expectedPaneId")?);
    if parts.is_empty() || host.is_empty() || pane.is_empty() {
        return Err(invalid());
    }
    let parts = tokio::task::spawn_blocking(move || {
        parts
            .into_iter()
            .map(|(kind, bytes)| {
                if kind == "image" {
                    images::Attachment::checked(bytes.to_vec()).map(terminal::MessagePart::Image)
                } else {
                    String::from_utf8(bytes.to_vec())
                        .map(terminal::MessagePart::Paste)
                        .map_err(|_| "Pasted text must be UTF-8.".to_owned())
                }
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    })
    .await
    .map_err(|_| invalid())?
    .map_err(|message| ApiError::new(400, "attachments", message))?;
    let runtime = a.runtime.borrow().clone();
    terminal::send(
        &runtime.config,
        &runtime.discovery,
        &id,
        text,
        Some(host),
        Some(pane),
        parts,
    )
    .await
    .map(Json)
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
                vec![],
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
        ("POST", "stop") => s.connect.stop().await?,
        ("POST", "start") => s.connect.start().await?,
        ("POST", "rotate") => s.connect.rotate().await?,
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
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; connect-src 'self' data:; base-uri 'none'; frame-ancestors 'none'",
        ),
    ] {
        r.headers_mut().insert(
            axum::http::HeaderName::from_static(k),
            axum::http::HeaderValue::from_static(v),
        );
    }
    r
}
pub fn panic_response(payload: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic".into());
    tracing::error!(payload = %message, "request handler panicked");
    ApiError::new(500, "internal", "The server hit an internal error.").into_response()
}

pub fn router(a: Shared) -> Router {
    let attachments = post(attachment_message).layer(DefaultBodyLimit::max(ATTACHMENT_LIMIT));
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
        .route("/api/sessions/{id}/attachments", attachments.clone())
        // Open tabs from the initial image composer still use this path.
        .route("/api/sessions/{id}/images", attachments)
        .route("/api/connect/{op}", post(connect).get(connect))
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(headers))
        .layer(CatchPanicLayer::custom(panic_response))
        .with_state(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn a_panicking_route_returns_json_500() {
        use tower::util::ServiceExt;
        async fn boom() -> &'static str {
            panic!("boom")
        }
        let app = Router::new()
            .route("/boom", get(boom))
            .layer(CatchPanicLayer::custom(panic_response));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/boom")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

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
