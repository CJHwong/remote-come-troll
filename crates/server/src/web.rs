use crate::{
    a2a,
    auth::{self, Context, Role},
    config::Config,
    connect::Connect,
    discovery::{Discovery, Lookup, Scope, Session, select_row, valid_id},
    error::{ApiError, Result},
    files, held, images, terminal,
    transcripts::Store,
};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use qrcode::{QrCode, render::svg};
use rc_troll_agents::question::read_answer;
use rc_troll_core::{
    l1_entities::message::Part,
    l2_use_cases::{answer_question::Reply, send_message::Message, tasks::Tasks},
};
use rust_embed::RustEmbed;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, atomic::AtomicU16},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, Semaphore, watch};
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
    /// Apply a reloaded config to the running share. `forward` is the address the
    /// HTTP listener holds once this reload completes. The startup preference acts
    /// only at launch, so a reload keeps the sharing state it found.
    pub async fn reconfigure(
        &mut self,
        next: &Config,
        forward: std::net::SocketAddr,
    ) -> std::result::Result<(), String> {
        self.connect.reconfigure(next, forward).await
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
    pub trust: Arc<auth::Trust>,
    pub bound_port: AtomicU16,
    /// Bounds the number of live SSE streams so a client cannot pin an
    /// unbounded number of snapshot loops.
    pub streams: Arc<Semaphore>,
    /// One shared clock for every stream. Clients keep their own selected
    /// session; only the wake-up is shared.
    pub ticks: watch::Receiver<u64>,
    /// The last plan usage reading per machine.
    pub usage: Arc<crate::usage::Usage>,
    pub shaman: Mutex<crate::shaman::Preview>,
    /// The messages between agents. In the app they belong to the app, not to one listener.
    pub tasks: Arc<Tasks<Session>>,
}
/// The most live SSE streams at once.
pub const STREAMS: usize = 32;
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
fn live(s: &Session) -> Result<()> {
    if s.connection == "offline" {
        return Err(ApiError::new(
            409,
            "offline",
            "This session's host is offline. Live operations are disabled.",
        ));
    }
    Ok(())
}
/// Finish `work` also when the client goes away. hyper drops the handler at that moment, and
/// half of a tmux operation leaves a draft without its Enter or a window without its cleanup.
pub(crate) async fn to_the_end<Output: Send + 'static>(
    work: impl Future<Output = Output> + Send + 'static,
) -> Output {
    match tokio::spawn(work).await {
        Ok(output) => output,
        // The panic layer of the router answers it, as it does for every other handler.
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}
/// Record the delivery decision after the fact. `unconfirmed` means text may
/// have reached the draft, so it is neither a clean allow nor a refusal.
fn audit_terminal(a: &App, context: Context, action: &str, id: &str, result: &Result<Value>) {
    let (decision, code) = match result {
        Ok(_) => ("allow", "ok"),
        Err(error) if matches!(error.code.as_str(), "unconfirmed" | "draft_only") => {
            ("uncertain", error.code.as_str())
        }
        Err(error) => ("deny", error.code.as_str()),
    };
    a.trust.record(
        context,
        &format!("terminal.{action}"),
        decision,
        &format!("session={id} code={code}"),
    );
}
fn scoped(s: &Session, host: Option<&str>) -> Result<()> {
    if host.is_some_and(|host| !host.is_empty() && host != s.host) {
        return Err(ApiError::new(
            409,
            "stale",
            "The selected session is on another host.",
        ));
    }
    Ok(())
}
pub(crate) fn validate_id(id: &str) -> Result<()> {
    if id.len() > 128 || !valid_id(id) {
        Err(ApiError::new(404, "", "unknown session"))
    } else {
        Ok(())
    }
}
pub(crate) fn object(body: &Bytes) -> Result<Value> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|_| ApiError::new(400, "", "the request body must be JSON"))?;
    if !v.is_object() {
        return Err(ApiError::new(400, "", "the request body must be an object"));
    }
    Ok(v)
}
/// How long a finished reply waits before it calls the phone. A person at the computer
/// reads it in that time. The wait is here and not on the phone, because the phone's own
/// timers stop while it sleeps, and only a packet wakes it.
const SETTLE_SECONDS: i64 = 30;

/// When the session last asked for a person, and the place of that record in the log.
/// Unlike the receipt, a later reminder about the same thing does not change it.
fn asked(session: &Session) -> Value {
    match &session.history {
        Some(event) if !session.superseded(event) => {
            json!({"at":event.asked,"position":event.ask_position})
        }
        _ => json!({"at":session.status_updated_at.unwrap_or_default() / 1000,"position":null}),
    }
}

/// The start of the reply that calls, or nothing when the log does not hold it.
fn said(session: &Session) -> String {
    match &session.history {
        Some(event) if !session.superseded(event) => {
            crate::excerpt::plain(event.reply().unwrap_or_default())
        }
        _ => String::new(),
    }
}

/// What a phone in a pocket has to know about one session. Of the conversation it holds only
/// the start of a finished reply, and the phone keeps that from a lock screen that hides content.
fn brief(session: &Session, now_seconds: i64) -> Value {
    let mark = asked(session);
    // A remote clock can run ahead. Its reply then calls at once instead of never.
    let age = now_seconds - mark["at"].as_i64().unwrap_or_default();
    let kind = match (session.status.as_str(), session.dot()) {
        ("needs_you", _) if session.needs_input => "needs",
        ("needs_you", "failed") => "failed",
        ("needs_you", _) if (0..SETTLE_SECONDS).contains(&age) => "quiet",
        ("needs_you", _) => "finished",
        (_, "working") => "working",
        _ => "quiet",
    };
    let calls = matches!(kind, "needs" | "failed" | "finished");
    json!({"id":session.session_id,"host":session.host,"title":session.title,"paneId":session.pane_id,
        "kind":kind,"detail":if kind == "needs" { session.status_detail.as_str() } else { "" },
        "said":if matches!(kind, "finished" | "failed") { said(session) } else { String::new() },
        "mark":if calls { mark } else { Value::Null }})
}
impl App {
    /// Whether agents may send messages now. The owner can change it at any time, so each
    /// request asks again.
    pub fn agent_messages(&self) -> Result<()> {
        if self.runtime.borrow().config.agent_messages.enabled {
            return Ok(());
        }
        Err(ApiError::new(
            403,
            "off",
            "Messages between agents are off. The user can turn them on in the settings.",
        ))
    }
    async fn brief(&self) -> Value {
        let runtime = self.runtime.borrow().clone();
        let sessions = runtime.discovery.console_view().await;
        let time = now();
        let mut rows: Vec<_> = sessions.iter().map(|s| brief(s, time / 1000)).collect();
        held::call(self, &mut rows);
        json!({"sessions":rows,"serverTime":time})
    }
    async fn snapshot(
        &self,
        id: &str,
        host: Option<&str>,
        after: i64,
        since: i64,
        refresh: bool,
    ) -> Value {
        let runtime = self.runtime.borrow().clone();
        let sessions = runtime.discovery.console_view().await;
        self.transcripts.prune(
            &sessions
                .iter()
                .map(|s| (s.host.clone(), s.runtime.clone(), s.session_id.clone()))
                .collect(),
        );
        let selected = match select_row(&sessions, id, host) {
            Some(s) => {
                self.selected(s, after, since, &runtime.config, refresh)
                    .await
            }
            None => Value::Null,
        };
        let mut v = runtime.discovery.diagnostics().await;
        v["configError"] = json!(self.config_error.borrow().as_str());
        let mut rows: Vec<_> = sessions.iter().map(Session::public).collect();
        held::mark(self, &mut rows);
        v["sessions"] = Value::Array(rows);
        v["selected"] = selected;
        v["starters"] = Value::Array(
            runtime
                .config
                .starter
                .iter()
                .map(|starter| json!({"name":starter.name,"label":starter.label,"runtime":starter.runtime,"hosts":starter.hosts}))
                .collect(),
        );
        v["serverTime"] = json!(now());
        v
    }
    async fn selected(
        &self,
        s: &Session,
        after: i64,
        since: i64,
        config: &Config,
        refresh: bool,
    ) -> Value {
        let mut v = json!({"id":s.session_id,"runtime":s.runtime,"title":s.title,"status":s.status,"statusDetail":s.status_detail,"dotState":s.dot(),"needsInput":s.needs_input,"cwd":s.cwd,"paneId":s.pane_id,"tmuxTarget":s.tmux_target,"host":s.host,"hasTranscript":!s.transcript_path.is_empty(),"question":null,"transcriptError":null,"messages":[],"toolUpdates":[],"reset":false,"nextSeq":0,"earliestSeq":0,"titleFromTranscript":""});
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
                refresh,
            )
            .await
        {
            if let Some(title) = data.as_object_mut().and_then(|d| d.remove("title")) {
                // The transcript repeats the agent's own title after a name that you chose.
                if !s.named && title.as_str().is_some_and(|t| !t.is_empty()) {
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
    async fn find(&self, id: &str, host: Option<&str>, status: u16) -> Result<Session> {
        match self.discovery.lookup(id, host, Scope::Tmux).await {
            Lookup::Found(session) => Ok(*session),
            Lookup::Ambiguous => Err(ApiError::new(
                409,
                "host",
                "Two machines have this session. Open it from the session list again.",
            )),
            Lookup::Missing => Err(ApiError::new(
                status,
                "stale",
                "this session is no longer live",
            )),
        }
    }
}
/// The caller's role, and this host's name so a phone can label the computer.
async fn session_identity(
    State(shared): State<Shared>,
    Extension(context): Extension<Context>,
) -> Json<Value> {
    Json(json!({"role":context.role, "host":shared.runtime.borrow().discovery.hostname()}))
}
/// Read-only, so a phone may read it too.
async fn usage(State(a): State<Shared>) -> Json<Value> {
    Json(json!({"machines": a.usage.snapshot()}))
}
/// A tap on a meter. The reader refuses a reading under a minute old.
async fn usage_refresh(State(a): State<Shared>, Query(q): Query<Q>) -> Json<Value> {
    let host = q.get("host").map_or("", String::as_str);
    Json(json!({"reading": a.usage.ask(host)}))
}
async fn state(
    State(a): State<Shared>,
    Query(q): Query<Q>,
    Extension(context): Extension<Context>,
) -> Json<Value> {
    let mut value = a
        .snapshot(
            q.get("session").map_or("", String::as_str),
            q.get("host").map(String::as_str),
            integer(q.get("after")),
            integer(q.get("since")),
            false,
        )
        .await;
    value["role"] = json!(context.role);
    Json(value)
}
async fn events(
    State(a): State<Shared>,
    Query(q): Query<Q>,
    headers: HeaderMap,
    credential: Option<axum::Extension<crate::auth::Credential>>,
) -> Response {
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
    // A phone in the background holds this form all day, so it carries only what a
    // notification shows, and a quiet stream sends little.
    let brief = q.get("brief").is_some_and(|s| s == "1");
    let quiet = Duration::from_secs(if brief { 60 } else { 15 });
    let Ok(permit) = a.streams.clone().try_acquire_owned() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json")],
            Body::from(json!({"error":"Too many live panels. Close another tab."}).to_string()),
        )
            .into_response();
    };
    // A phone in the background shows no meter, so it must not make the reads more frequent.
    let page = (!brief).then(|| a.usage.open_page());
    let mut stop = a.stop.clone();
    let mut ticks = a.ticks.clone();
    let host = q.get("host").cloned();
    // The stream was admitted once. It keeps going only while the credential that
    // admitted it stays current, so an expired or revoked credential ends it.
    let credential = credential.map(|axum::Extension(credential)| credential);
    let mut recheck = tokio::time::interval(Duration::from_secs(30));
    // A revocation or a replaced token wakes the stream at once, so it rechecks the
    // credential without waiting for a tick or the 30 second timer.
    let mut trust_changes = a.trust.changes();
    let stream = async_stream::stream! {
       let _permit = permit;
       let _page = page;
       let mut previous=None;
       let mut refresh=true;
       loop{
        if !credential.as_ref().is_some_and(|credential| a.trust.still_current(credential)) {
            break;
        }
        let first=std::mem::take(&mut refresh);
        let read=async{if brief{a.brief().await}else{a.snapshot(&id,host.as_deref(),after,since,first).await}};
        let mut data=tokio::select!{_=stop.changed()=>break,v=read=>v};
        since=data.as_object_mut().unwrap().remove("serverTime").and_then(|v|v.as_i64()).unwrap_or(since);
        after=data["selected"]["nextSeq"].as_i64().unwrap_or(after);
        // A snapshot can take seconds on a slow remote. Check again before sending it.
        if !credential.as_ref().is_some_and(|credential| a.trust.still_current(credential)) {
            break;
        }
        if previous.as_ref()!=Some(&data){
           previous=Some(data.clone());data["serverTime"]=json!(since);
           yield Ok::<Event,Infallible>(Event::default().event("state").id(format!("{after}:{since}")).data(data.to_string()));
           if once{break}
        }
        tokio::select!{_=stop.changed()=>break,_=ticks.changed()=>{},_=trust_changes.changed()=>{},_=recheck.tick()=>{}}
       }
    };
    (
        [("x-accel-buffering", "no")],
        Sse::new(stream).keep_alive(KeepAlive::new().interval(quiet).text("ping")),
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
    let host = q.get("host").map(String::as_str);
    let v = match action.as_str() {
        "screen" => {
            let pane = q.get("expectedPaneId").map(String::as_str);
            terminal::screen(&runtime.config, &runtime.discovery, &id, host, pane).await?
        }
        "file" => {
            let p = q
                .get("path")
                .filter(|p| !p.is_empty())
                .ok_or_else(|| ApiError::new(400, "path", "path is required"))?;
            let session = runtime.find(&id, host, 404).await?;
            scoped(&session, host)?;
            live(&session)?;
            files::read(&runtime.config, &session, p).await?
        }
        "earlier" => {
            let limit = integer(q.get("limit"));
            let session = runtime.find(&id, host, 409).await?;
            scoped(&session, host)?;
            a.transcripts
                .earlier(
                    &session,
                    integer(q.get("before")),
                    if limit == 0 {
                        200
                    } else {
                        limit.min(400) as usize
                    },
                )
                .await?
        }
        "search" | "search/around" => {
            let session = runtime.find(&id, host, 409).await?;
            scoped(&session, host)?;
            let text = |key: &str| q.get(key).map_or("", String::as_str);
            if action == "search" {
                let reader = text("reader");
                a.transcripts.search(&session, text("q"), reader).await?
            } else {
                let seq = integer(q.get("seq"));
                a.transcripts.around(&session, seq).await?
            }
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
            let s = runtime.find(&id, host, 409).await?;
            scoped(&s, host)?;
            live(&s)?;
            let output = a
                .transcripts
                .task_output(&s, task, &runtime.config)
                .await
                .ok_or_else(|| ApiError::new(404, "task", "the task output is not available"))?;
            // A helper or connection failure on the remote host is a server error, not
            // task text. The message tells the user what to fix, such as an old helper.
            if output["error"] == "remote" {
                let message = output["text"]
                    .as_str()
                    .unwrap_or("The remote host did not answer.");
                return Err(ApiError::new(502, "remote", message));
            }
            output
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
    Extension(context): Extension<Context>,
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
            "text" | "expectedHost" | "expectedPaneId" | "requestId"
                if !fields.contains_key(&key) =>
            {
                fields.insert(
                    key,
                    String::from_utf8(bytes.to_vec()).map_err(|_| invalid())?,
                );
            }
            _ => return Err(invalid()),
        }
    }
    let mut get = |key: &str| fields.remove(key).ok_or_else(invalid);
    let (text, host, pane) = (get("text")?, get("expectedHost")?, get("expectedPaneId")?);
    if parts.is_empty() || host.is_empty() || pane.is_empty() {
        return Err(invalid());
    }
    let parts = tokio::task::spawn_blocking(move || {
        parts
            .into_iter()
            .map(|(kind, bytes)| {
                if kind == "image" {
                    images::Attachment::checked(bytes.to_vec()).map(Part::Image)
                } else {
                    String::from_utf8(bytes.to_vec())
                        .map(Part::Paste)
                        .map_err(|_| "Pasted text must be UTF-8.".to_owned())
                }
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    })
    .await
    .map_err(|_| invalid())?
    .map_err(|message| ApiError::new(400, "attachments", message))?;
    let request = fields.remove("requestId");
    to_the_end(async move {
        let runtime = a.runtime.borrow().clone();
        let result = terminal::send(
            &runtime.config,
            &runtime.discovery,
            Message {
                session: &id,
                text: &text,
                host: Some(&host),
                pane: Some(&pane),
                parts,
                request: request.as_deref(),
            },
        )
        .await;
        audit_terminal(&a, context, "attachments", &id, &result);
        result.map(Json)
    })
    .await
}

async fn session_post(
    State(a): State<Shared>,
    Path((id, action)): Path<(String, String)>,
    Extension(context): Extension<Context>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>> {
    to_the_end(session_operation(a, id, action, context, headers, body)).await
}

async fn session_operation(
    a: Shared,
    id: String,
    action: String,
    context: Context,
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
            let result = terminal::send(
                &runtime.config,
                &runtime.discovery,
                Message {
                    session: &id,
                    text: v["text"]
                        .as_str()
                        .ok_or_else(|| ApiError::new(400, "", "text must be a string"))?,
                    host: v["expectedHost"].as_str(),
                    pane: v["expectedPaneId"].as_str(),
                    parts: vec![],
                    request: v["requestId"].as_str(),
                },
            )
            .await;
            audit_terminal(&a, context, &action, &id, &result);
            result?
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
            let result = if action == "input" {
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
                .await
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
                .await
            };
            audit_terminal(&a, context, &action, &id, &result);
            result?
        }
        "answer" => {
            let field = |key: &str| {
                v[key]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| ApiError::new(400, "answers", format!("{key} is required")))
            };
            let answers = v["answers"]
                .as_array()
                .and_then(|answers| answers.iter().map(read_answer).collect())
                .ok_or_else(|| ApiError::new(400, "answers", "answers must be a list"))?;
            let reply = Reply {
                session: &id,
                question: field("questionId")?,
                request: field("requestId")?,
                host: field("expectedHost")?,
                pane: field("expectedPaneId")?,
                answers,
            };
            let result =
                terminal::answer(&runtime.config, &runtime.discovery, &a.transcripts, reply).await;
            audit_terminal(&a, context, &action, &id, &result);
            result?
        }
        "acknowledge" => acknowledge(&runtime, &id, &v).await?,
        "files/exist" => {
            let paths: Vec<String> = serde_json::from_value(v["paths"].clone())
                .map_err(|_| ApiError::new(400, "paths", "paths must be a list of strings"))?;
            if paths.len() > 300 || paths.iter().any(|p| p.chars().count() > 1000) {
                return Err(ApiError::new(400, "paths", "too many or oversized paths"));
            }
            let session = runtime.find(&id, v["host"].as_str(), 404).await?;
            scoped(&session, v["host"].as_str())?;
            live(&session)?;
            files::exist(&runtime.config, &session, &paths).await?
        }
        _ => return Err(ApiError::new(404, "", "unknown session operation")),
    };
    Ok(Json(result))
}
/// Clear the unread status up to the receipt the page showed.
async fn acknowledge(runtime: &Runtime, id: &str, request: &Value) -> Result<Value> {
    let host = request["expectedHost"]
        .as_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| ApiError::new(400, "host", "expectedHost is required"))?;
    let shown = serde_json::from_value(request["receipt"].clone())
        .map_err(|_| ApiError::new(400, "receipt", "receipt is required"))?;
    let session = runtime.find(id, Some(host), 409).await?;
    live(&session)?;
    runtime
        .discovery
        .acknowledge(&session, shown)
        .map_err(|error| {
            tracing::warn!(%error, "cannot save a web acknowledgement");
            ApiError::new(
                503,
                "checkpoint",
                "The server could not save the cleared status.",
            )
        })?;
    Ok(json!({"ok":true}))
}
/// Administrative operations use the authenticated owner role, never a source
/// address. The pipe forwards over loopback, so an address proves nothing.
fn operator(h: &HeaderMap) -> Result<()> {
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
    Path(op): Path<String>,
    Extension(context): Extension<Context>,
    h: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Result<Response> {
    if method == "POST" {
        operator(&h)?
    }
    // The middleware already denies a device, and this keeps the rule local to
    // the controller as well.
    if context.role != Role::Owner {
        return Err(ApiError::new(
            403,
            "owner",
            "Only the desktop owner can manage remote access.",
        ));
    }
    let mut s = a.sharing.lock().await;
    let outcome = match (method.as_str(), op.as_str()) {
        // No audit line: see the guard.
        ("GET", "status") => return Ok(Json(s.connect.status().await).into_response()),
        ("GET", "qr.svg") => {
            let v = s.connect.status().await;
            match v["pairUri"].as_str().filter(|s| !s.is_empty()) {
                Some(uri) => {
                    a.trust
                        .record(context, "connect.qr", "allow", "pairing code issued");
                    return qr(uri);
                }
                None => Err(ApiError::new(
                    404,
                    "connect",
                    "No pairing code is live. Choose Pair New Device.",
                )),
            }
        }
        ("POST", "stop") => s.connect.stop().await,
        ("POST", "start") => s.connect.start().await,
        ("POST", "pair") => s.connect.pair().await,
        ("POST", "rotate") => s.connect.rotate().await,
        ("POST", "revoke") => {
            let peer = if body.is_empty() {
                None
            } else {
                object(&body)
                    .ok()
                    .and_then(|v| v["peer"].as_str().map(str::to_owned))
            };
            s.connect.revoke(peer.as_deref()).await
        }
        _ => Err(ApiError::new(405, "", "unsupported operation")),
    };
    match outcome {
        Ok(v) => {
            a.trust
                .record(context, &format!("connect.{op}"), "allow", method.as_str());
            Ok(Json(v).into_response())
        }
        Err(e) => {
            a.trust
                .record(context, &format!("connect.{op}"), "deny", &e.code);
            Err(e)
        }
    }
}
/// One name for the exact content of all assets. A new build gets a new name.
fn assets_version() -> String {
    let mut all = Sha256::new();
    for path in Assets::iter() {
        if let Some(file) = Assets::get(&path) {
            all.update(path.as_bytes());
            all.update(file.metadata.sha256_hash());
        }
    }
    all.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The page names its files under the version, and their own relative links stay under it.
/// So a browser can keep each file, and still gets all of them again after an update.
fn page() -> String {
    include_str!("../web/page.html")
        .replace("\"/static/", &format!("\"/static/{}/", assets_version()))
}

async fn asset(Path(path): Path<String>) -> Response {
    let is_version = |part: &str| part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit());
    // A page from before an update still asks under its old version. It gets the new file,
    // but must not keep it under that name.
    let (name, keep) = match path.split_once('/') {
        Some((version, name)) if version == assets_version() => {
            (name, "private, max-age=31536000, immutable")
        }
        Some((version, name)) if is_version(version) => (name, "no-store"),
        _ => (path.as_str(), "no-store"),
    };
    match Assets::get(name) {
        Some(f) => (
            [
                (
                    header::CONTENT_TYPE,
                    mime_guess::from_path(name)
                        .first_or_octet_stream()
                        .to_string(),
                ),
                (header::CACHE_CONTROL, keep.to_owned()),
            ],
            f.data.into_owned(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
/// Marks a reply that holds an HTML file of a session, which nobody here wrote or checked.
#[derive(Clone, Copy)]
struct Sealed {
    scripts: bool,
}
impl Sealed {
    /// `sandbox` without `allow-same-origin` makes the file a stranger to the console, also
    /// when somebody opens its address directly. Local styles, pictures and fonts arrive
    /// inside the page as data, and it may load nothing else.
    fn policy(self) -> &'static str {
        if self.scripts {
            "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline' data:; img-src data: blob:; media-src data: blob:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'"
        } else {
            "sandbox; default-src 'none'; style-src 'unsafe-inline' data:; img-src data:; media-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'"
        }
    }
}

/// An HTML file as a page for the sealed frame in the file reader.
async fn file_page(
    State(a): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Result<Response> {
    validate_id(&id)?;
    let path = q.get("path").map(String::as_str).unwrap_or_default();
    let host = q.get("host").map(String::as_str);
    let runtime = a.runtime.borrow().clone();
    let session = runtime.find(&id, host, 404).await?;
    scoped(&session, host)?;
    live(&session)?;
    let file = files::read(&runtime.config, &session, path).await?;
    let text = file["text"]
        .as_str()
        .filter(|_| files::is_page(&file))
        .ok_or_else(|| ApiError::new(415, "kind", "only an HTML file has a page preview"))?;
    let scripts = q.get("scripts").is_some_and(|value| value == "1");
    let file_path = file["path"].as_str().unwrap_or(path);
    let page =
        crate::html_preview::inline_local(&runtime.config, &session, file_path, text, scripts)
            .await;
    let mut page = Html(page).into_response();
    page.extensions_mut().insert(Sealed { scripts });
    Ok(page)
}

async fn headers(request: axum::extract::Request<Body>, next: Next) -> Response {
    let mut r = next.run(request).await;
    let sealed = r.extensions().get::<Sealed>().copied();
    // Only an asset under its version says otherwise. Everything else can be private.
    r.headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(axum::http::HeaderValue::from_static("no-store"));
    for (k, v) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        // Only the console itself may frame a sealed file, and nothing may frame the rest.
        (
            "x-frame-options",
            if sealed.is_some() { "SAMEORIGIN" } else { "DENY" },
        ),
        (
            "content-security-policy",
            sealed.map_or("default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; connect-src 'self' data:; base-uri 'none'; frame-ancestors 'none'", Sealed::policy),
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
            get(|| async { Html(page()) }),
        )
        .route("/static/{*path}", get(asset))
        .route(
            "/api/health",
            get(|State(a): State<Shared>| async move {
                let runtime=a.runtime.borrow();
                Json(json!({"ok":true,"service":"rc-troll","protocol":1,"version":env!("CARGO_PKG_VERSION"),
                    "pid":std::process::id(),"host":runtime.config.server.host,
                    "port":runtime.config.server.port,"configError":a.config_error.borrow().as_str()}))
            }),
        )
        .route("/api/auth", post(auth::bootstrap))
        .route("/api/auth/launch", post(auth::launch))
        .route("/api/session", get(session_identity))
        .route("/api/state", get(state))
        .route("/api/events", get(events))
        .route("/api/shaman", get(crate::shaman::status).post(crate::shaman::change))
        .route("/api/usage", get(usage))
        .route("/api/usage/refresh", post(usage_refresh))
        .route("/api/sessions", post(crate::start::start))
        .route("/api/folders", get(crate::folders::list))
        .route(
            "/api/sessions/{id}/{*action}",
            get(session_get).post(session_post),
        )
        .route("/api/sessions/{id}/page", get(file_page))
        .route("/api/sessions/{id}/held", get(held::list).post(held::decide))
        .route("/api/sessions/{id}/attachments", attachments.clone())
        // Open tabs from the initial image composer still use this path.
        .route("/api/sessions/{id}/images", attachments)
        .route("/api/connect/{op}", post(connect).get(connect))
        .merge(a2a::routes())
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn_with_state(a.clone(), auth::guard))
        .layer(CatchPanicLayer::custom(panic_response))
        // Outermost: every response, including a rejection or a panic, carries
        // the same browser security headers.
        .layer(middleware::from_fn(headers))
        .with_state(a)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    fn row(session_id: &str, host: &str) -> Session {
        Session {
            session_id: session_id.into(),
            host: host.into(),
            ..Session::default()
        }
    }

    #[test]
    fn a_session_id_on_two_machines_needs_the_host() {
        let rows = vec![row("abc", "office"), row("abc", "lab")];
        assert!(select_row(&rows, "abc", None).is_none());
        assert_eq!(select_row(&rows, "abc", Some("lab")).unwrap().host, "lab");
        assert!(select_row(&rows, "abc", Some("cloud")).is_none());
    }

    #[test]
    fn a_unique_session_id_selects_without_a_host() {
        let rows = vec![row("abc", "office"), row("def", "lab")];
        assert_eq!(select_row(&rows, "abc", None).unwrap().host, "office");
        assert!(select_row(&rows, "xyz", None).is_none());
    }

    #[tokio::test]
    async fn a_browser_keeps_an_asset_only_under_its_version() {
        use tower::util::ServiceExt;
        async fn kept(path: String) -> (StatusCode, String) {
            let app = Router::new()
                .route("/static/{*path}", get(asset))
                .layer(middleware::from_fn(headers));
            let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
            let reply = app.oneshot(request).await.unwrap();
            let keep = reply.headers()[header::CACHE_CONTROL].to_str().unwrap();
            (reply.status(), keep.to_owned())
        }
        let version = assets_version();
        assert!(page().contains(&format!("\"/static/{version}/app.js\"")));
        assert!(!page().contains("\"/static/app.js\""));
        let forever = "private, max-age=31536000, immutable".to_owned();
        let current = kept(format!("/static/{version}/app.js")).await;
        assert_eq!(current, (StatusCode::OK, forever));
        for path in [
            "app.js",
            "0123456789abcdef/app.js",
            "fonts/OFL-jetbrainsmono.txt",
        ] {
            let reply = kept(format!("/static/{path}")).await;
            assert_eq!(reply, (StatusCode::OK, "no-store".to_owned()), "{path}");
        }
        let missing = kept(format!("/static/{version}/none.js")).await;
        assert_eq!(missing, (StatusCode::NOT_FOUND, "no-store".to_owned()));
    }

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
    fn administrative_requests_must_be_same_origin() {
        let mut h = HeaderMap::new();
        h.insert("host", "127.0.0.1:8788".parse().unwrap());
        h.insert("origin", "http://127.0.0.1:8788".parse().unwrap());
        operator(&h).unwrap();
        h.append("origin", "http://other.test".parse().unwrap());
        assert_eq!(operator(&h).unwrap_err().status, 403);
        // A source address is never part of the decision; a forwarded request
        // is denied by the authenticated role, not by where it came from.
        h.remove("origin");
        h.insert("origin", "http://127.0.0.1:8788".parse().unwrap());
        h.insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        operator(&h).unwrap();
    }

    pub(crate) fn test_app(
        cfg: &Config,
        discovery: crate::Discovery,
        trust: Arc<crate::auth::Trust>,
    ) -> Shared {
        use std::sync::atomic::AtomicU16;
        use tokio::sync::{Semaphore, watch};
        // A dropped sender ends a stream at once, so the senders live as long as the test.
        let (stop_sender, stop) = watch::channel(false);
        let (tick_sender, ticks) = watch::channel(0u64);
        std::mem::forget((stop_sender, tick_sender));
        Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery,
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(crate::connect::Connect::new(
                cfg,
                false,
                trust.clone(),
            ))),
            stop,
            trust,
            bound_port: AtomicU16::new(0),
            streams: Arc::new(Semaphore::new(4)),
            ticks,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        })
    }

    async fn call(
        app: &Shared,
        method: &str,
        uri: &str,
        token: &str,
        body: &str,
    ) -> (StatusCode, Value) {
        use tower::util::ServiceExt;
        let response = router(app.clone())
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("host", "127.0.0.1:8788")
                    .header("origin", "http://127.0.0.1:8788")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// T01, T02 through the real discovery merge, checkpoint, view, router and JSON. Only
    /// the process scan is fixed. One id lives on this machine under two hosts' names and
    /// on two remotes, and every row must reach the API as its own session.
    #[tokio::test]
    async fn one_session_id_on_three_hosts_reaches_the_api_as_three_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        for name in ["office", "lab"] {
            cfg.remote.push(crate::config::RemoteConfig {
                name: name.into(),
                ssh: "unused".into(),
                ..Default::default()
            });
        }
        let row = |host: &str, pane: &str, title: &str| Session {
            session_id: "dup".into(),
            runtime: "claude".into(),
            host: host.into(),
            pane_id: pane.into(),
            agent_pid: 4242,
            title: title.into(),
            status: "idle".into(),
            updated_at: Some(1_000),
            ..Session::default()
        };
        let discovery = crate::Discovery::new(cfg.clone());
        discovery
            .seed(
                vec![row("Local", "%1", "local work")],
                &[
                    ("office", vec![row("office", "%7", "office work")]),
                    ("lab", vec![row("lab", "%9", "lab work")]),
                ],
            )
            .await;
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let owner = trust.owner_fragment().to_owned();
        let app = test_app(&cfg, discovery, trust);

        let (status, state) = call(&app, "GET", "/api/state", &owner, "").await;
        assert_eq!(status, StatusCode::OK);
        let sessions = state["sessions"].as_array().unwrap();
        let mut seen: Vec<_> = sessions
            .iter()
            .filter(|s| s["id"] == "dup")
            .map(|s| {
                (
                    s["host"].as_str().unwrap().to_owned(),
                    s["paneId"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            [
                ("Local".into(), "%1".into()),
                ("lab".into(), "%9".into()),
                ("office".into(), "%7".into())
            ]
        );

        // A legacy request without a host selects nothing and writes nothing.
        let (_, state) = call(&app, "GET", "/api/state?session=dup", &owner, "").await;
        assert!(state["selected"].is_null());
        let (status, error) = call(
            &app,
            "POST",
            "/api/sessions/dup/messages",
            &owner,
            r#"{"text":"hello"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(error["code"], "host", "{error}");
        let (status, _) = call(&app, "GET", "/api/sessions/dup/screen", &owner, "").await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Naming the host selects exactly that machine's row.
        for (host, pane, title) in [("office", "%7", "office work"), ("lab", "%9", "lab work")] {
            let (_, state) = call(
                &app,
                "GET",
                &format!("/api/state?session=dup&host={host}"),
                &owner,
                "",
            )
            .await;
            assert_eq!(state["selected"]["host"], host);
            assert_eq!(state["selected"]["paneId"], pane);
            assert_eq!(state["selected"]["title"], title);
        }
    }

    #[tokio::test]
    async fn an_html_file_of_a_session_comes_sealed() {
        use tower::util::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("report.HTML"), "<h1>Report</h1>").unwrap();
        std::fs::write(work.join("notes.md"), "# Notes").unwrap();
        std::fs::write(dir.path().join("outside.html"), "<h1>Outside</h1>").unwrap();
        let discovery = crate::Discovery::open(cfg.clone(), true);
        let row = Session {
            session_id: "run".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            pane_id: "%1".into(),
            agent_pid: 4242,
            cwd: work.to_string_lossy().into_owned(),
            ..Session::default()
        };
        discovery.seed(vec![row], &[]).await;
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let owner = trust.owner_fragment().to_owned();
        let app = test_app(&cfg, discovery, trust);
        let get = async |uri: &str, token: &str| {
            let request = axum::http::Request::builder()
                .uri(uri)
                .header("host", "127.0.0.1:8788")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            router(app.clone()).oneshot(request).await.unwrap()
        };
        let header =
            |reply: &Response, name: &str| reply.headers()[name].to_str().unwrap().to_owned();
        let page = "/api/sessions/run/page?host=Local&path=report.HTML";

        let still = get(page, &owner).await;
        assert_eq!(still.status(), StatusCode::OK);
        assert_eq!(header(&still, "content-type"), "text/html; charset=utf-8");
        assert_eq!(header(&still, "x-frame-options"), "SAMEORIGIN");
        let policy = header(&still, "content-security-policy");
        assert!(
            policy.starts_with("sandbox; default-src 'none';"),
            "{policy}"
        );
        assert!(!policy.contains("script"), "{policy}");

        let moving = get(&format!("{page}&scripts=1"), &owner).await;
        let policy = header(&moving, "content-security-policy");
        assert!(
            policy.starts_with("sandbox allow-scripts; default-src 'none';"),
            "{policy}"
        );
        assert!(!policy.contains("allow-same-origin"), "{policy}");

        for (uri, token, status) in [
            (page, "wrong", StatusCode::UNAUTHORIZED),
            (
                "/api/sessions/run/page?host=Local&path=notes.md",
                &owner,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "/api/sessions/run/page?host=other&path=report.HTML",
                &owner,
                StatusCode::NOT_FOUND,
            ),
        ] {
            let refused = get(uri, token).await;
            assert_eq!(refused.status(), status, "{uri}");
            assert_eq!(header(&refused, "x-frame-options"), "DENY");
        }
        let outside = get(
            "/api/sessions/run/page?host=Local&path=../outside.html",
            &owner,
        )
        .await;
        assert!(outside.status().is_client_error(), "{}", outside.status());
    }

    /// A web clear covers what the page showed. A later reply shows as unread again.
    #[tokio::test]
    async fn a_web_clear_covers_only_the_reply_the_page_showed() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        std::fs::create_dir(dir.path().join("hosts")).unwrap();
        let day = dir
            .path()
            .join("hosts")
            .join(format!("{}-2099-01-01.jsonl", crate::hostname(dir.path())));
        let mut log = std::fs::File::create(day).unwrap();
        let reply = r#"{"session":"run","agent":"claude","ts":100,"event":"Stop"}"#;
        writeln!(log, "{reply}").unwrap();
        let discovery = crate::Discovery::open(cfg.clone(), true);
        let row = Session {
            session_id: "run".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            pane_id: "%1".into(),
            agent_pid: 4242,
            status: "idle".into(),
            ..Session::default()
        };
        discovery.seed(vec![row], &[]).await;
        let mut wakes = discovery.changes();
        wakes.mark_unchanged();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let owner = trust.owner_fragment().to_owned();
        let device = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let app = test_app(&cfg, discovery, trust);
        let path = "/api/sessions/run/acknowledge";
        let shown = async || {
            let (_, state) = call(&app, "GET", "/api/state", &owner, "").await;
            state["sessions"][0].clone()
        };
        let body = |host: &str, receipt: &Value| {
            json!({"expectedHost":host,"receipt":receipt}).to_string()
        };

        let first = shown().await;
        assert_eq!(first["dotState"], "attention", "{first}");
        let receipt = &first["receipt"];
        let (status, _) = call(&app, "POST", path, "wrong", &body("Local", receipt)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(&app, "POST", path, &owner, &body("office", receipt)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _) = call(&app, "POST", path, &owner, &body("", receipt)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(&app, "POST", path, &owner, &body("Local", &Value::Null)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(shown().await["dotState"], "attention");
        assert!(!wakes.has_changed().unwrap());

        // A reply that lands between the render and the click stays unread.
        writeln!(log, "{reply}").unwrap();
        let (status, error) = call(&app, "POST", path, &owner, &body("Local", receipt)).await;
        assert_eq!(status, StatusCode::OK, "{error}");
        let second = shown().await;
        assert_eq!(second["dotState"], "attention");

        // A phone may clear. The clear also wakes the native panel.
        let (status, _) = call(
            &app,
            "POST",
            path,
            &device,
            &body("Local", &second["receipt"]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(shown().await["dotState"], "ready");
        assert!(wakes.has_changed().unwrap());

        // A receipt from the future cannot hide a reply that does not exist yet.
        let future = json!({"at":i64::MAX,"position":{"file":"zzz","offset":u64::MAX}});
        let (status, _) = call(&app, "POST", path, &owner, &body("Local", &future)).await;
        assert_eq!(status, StatusCode::OK);
        writeln!(log, "{reply}").unwrap();
        assert_eq!(shown().await["dotState"], "attention");
    }

    /// The phone's background stream names each session's state, and never its text.
    /// It sends nothing when a change does not alter what a notification shows.
    #[tokio::test]
    async fn the_brief_stream_names_states_and_skips_other_changes() {
        use std::io::Write;
        use tower::util::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        std::fs::create_dir(dir.path().join("hosts")).unwrap();
        let day = dir
            .path()
            .join("hosts")
            .join(format!("{}-2099-01-01.jsonl", crate::hostname(dir.path())));
        let mut log = std::fs::File::create(day).unwrap();
        let start = now() / 1000 - 90;
        let mut event = |name: &str, after: i64, extra: Value| {
            let mut line =
                json!({"session":"run","agent":"claude","ts":start + after,"event":name});
            line.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            writeln!(log, "{line}").unwrap();
        };
        event("UserPromptSubmit", 0, json!({"turn":"t"}));
        let discovery = crate::Discovery::open(cfg.clone(), true);
        let row = Session {
            session_id: "run".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            title: "Fix the lamp".into(),
            pane_id: "%1".into(),
            agent_pid: 4242,
            status: "idle".into(),
            ..Session::default()
        };
        discovery.seed(vec![row], &[]).await;
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let device = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let mut app = test_app(&cfg, discovery, trust);
        let (tick, ticks) = watch::channel(0u64);
        Arc::get_mut(&mut app).unwrap().ticks = ticks;
        let open = async |token: &str| {
            router(app.clone())
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/events?brief=1")
                        .header("host", "127.0.0.1:8788")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        };
        assert_eq!(open("wrong").await.status(), StatusCode::UNAUTHORIZED);
        let mut body = open(&device).await.into_body();
        let mut read = async || {
            let frame = tokio::time::timeout(Duration::from_millis(600), next_data(&mut body))
                .await
                .ok()??;
            let text = String::from_utf8(frame.to_vec()).unwrap();
            let data = text.lines().find_map(|line| line.strip_prefix("data: "))?;
            Some(serde_json::from_str::<Value>(data).unwrap())
        };

        let first = read().await.expect("the first state");
        assert_eq!(
            first["sessions"][0],
            json!({"id":"run","host":"Local","title":"Fix the lamp","paneId":"%1",
                "kind":"working","detail":"","said":"","mark":null})
        );
        assert_eq!(first.as_object().unwrap().len(), 2, "{first}");

        // A tool call changes the page, but not the notification.
        event("PreToolUse", 1, json!({"turn":"t","tool":"Bash"}));
        tick.send(1).unwrap();
        assert_eq!(read().await, None);

        event(
            "Stop",
            2,
            json!({"turn":"t","message":"**Fixed.** See `lamp.rs`."}),
        );
        tick.send(2).unwrap();
        let done = read().await.expect("the finished state");
        assert_eq!(done["sessions"][0]["said"], "Fixed. See lamp.rs.");
        assert_eq!(done["sessions"][0]["kind"], "finished", "{done}");
        assert_eq!(done["sessions"][0]["mark"]["at"], start + 2);

        // Claude Code repeats itself a minute after each finish. That is not a new call.
        event(
            "Notification",
            62,
            json!({"turn":"t","notification_type":"idle_prompt"}),
        );
        tick.send(3).unwrap();
        assert_eq!(read().await, None);
    }

    /// An open Connect panel reads the status every few seconds. Those lines pushed the real
    /// events out of the log.
    #[tokio::test]
    async fn the_audit_log_keeps_every_denial_and_change_but_not_a_status_read() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = folder.path().into();
        let trust = Arc::new(crate::auth::Trust::open(folder.path()).unwrap());
        let owner = trust.owner_fragment().to_owned();
        let phone = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let app = test_app(&config, crate::Discovery::new(config.clone()), trust);
        let log = folder.path().join("logs/audit.log");
        let added = async |method: &str, uri: &str, token: &str| {
            let before = std::fs::read_to_string(&log).unwrap_or_default().len();
            call(&app, method, uri, token, "").await;
            std::fs::read_to_string(&log).unwrap_or_default()[before..].to_owned()
        };
        let status = "/api/connect/status";
        assert_eq!(added("GET", status, &owner).await, "");
        for (method, uri, token, decision) in [
            ("GET", status, &phone, "deny"),
            ("GET", status, &"f".repeat(64), "deny"),
            ("GET", "/api/connect/qr.svg", &owner, "deny"),
            ("POST", status, &owner, "deny"),
            ("POST", "/api/connect/start", &owner, "deny"),
            ("POST", "/api/connect/stop", &owner, "allow"),
        ] {
            let lines = added(method, uri, token).await;
            let wanted = format!("\"decision\":\"{decision}\"");
            assert!(lines.contains(&wanted), "{method} {uri}: {lines}");
        }
    }

    #[tokio::test]
    async fn only_a_page_with_meters_counts_as_a_watcher_of_plan_usage() {
        use tower::util::ServiceExt;
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = folder.path().into();
        let trust = Arc::new(crate::auth::Trust::open(folder.path()).unwrap());
        let owner = trust.owner_fragment().to_owned();
        let app = test_app(&config, crate::Discovery::new(config.clone()), trust);
        let open = async |uri: &str| {
            let request = axum::http::Request::builder()
                .uri(uri)
                .header("host", "127.0.0.1:8788")
                .header("authorization", format!("Bearer {owner}"))
                .body(Body::empty())
                .unwrap();
            router(app.clone()).oneshot(request).await.unwrap()
        };
        let phone = open("/api/events?brief=1").await;
        assert_eq!(phone.status(), StatusCode::OK);
        assert!(!app.usage.is_watched(), "a background phone counts");
        let page = open("/api/events").await;
        assert!(app.usage.is_watched());
        drop(page);
        assert!(!app.usage.is_watched(), "a closed page still counts");
        drop(phone);
    }

    #[test]
    fn a_brief_row_tells_a_question_a_failure_and_a_read_session_apart() {
        let row = |status: &str, dot: &str, needs_input: bool| {
            let session = Session {
                status: status.into(),
                dot_state: dot.into(),
                status_detail: "permission".into(),
                needs_input,
                ..Session::default()
            };
            let row = brief(&session, 1000);
            (
                row["kind"].as_str().unwrap().to_owned(),
                row["detail"].as_str().unwrap().to_owned(),
            )
        };
        assert_eq!(
            row("needs_you", "attention", true),
            ("needs".into(), "permission".into())
        );
        assert_eq!(
            row("needs_you", "failed", false),
            ("failed".into(), String::new())
        );
        // A question that you have seen does not call again, on any device.
        assert_eq!(row("idle", "ready", true).0, "quiet");
        assert_eq!(row("idle", "failed", false).0, "quiet");
        assert_eq!(row("idle", "interrupted", false).0, "quiet");
    }

    #[test]
    fn a_finished_reply_waits_before_it_calls_and_a_question_does_not() {
        let kind = |needs_input: bool, age: i64| {
            let session = Session {
                status: "needs_you".into(),
                needs_input,
                status_updated_at: Some(1_000_000),
                ..Session::default()
            };
            brief(&session, 1000 + age)["kind"].clone()
        };
        assert_eq!(kind(false, 0), "quiet");
        assert_eq!(kind(false, SETTLE_SECONDS - 1), "quiet");
        assert_eq!(kind(false, SETTLE_SECONDS), "finished");
        assert_eq!(kind(true, 0), "needs");
        assert_eq!(kind(false, -5), "finished");
    }

    /// Plan usage needs a session like every other route, and a phone may read it.
    #[tokio::test]
    async fn plan_usage_needs_a_session_and_serves_phones() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let device = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let owner = trust.owner_fragment().to_owned();
        let app = test_app(&cfg, crate::Discovery::new(cfg.clone()), trust.clone());
        let (status, _) = call(&app, "GET", "/api/usage", "wrong", "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(&app, "POST", "/api/usage/refresh?host=avery", "", "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        for token in [&owner, &device] {
            let (status, body) = call(&app, "GET", "/api/usage", token, "").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, json!({"machines": []}));
            let (status, body) =
                call(&app, "POST", "/api/usage/refresh?host=avery", token, "").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body,
                json!({"reading": false}),
                "avery is not a machine here"
            );
        }
    }

    /// F10: the desktop app asks a server it does not own for a launch code with the
    /// owner token. A device token gets 403, and the code opens exactly one session.
    #[tokio::test]
    async fn only_the_owner_gets_a_launch_code_and_it_opens_one_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let device = {
            let mut next = trust.snapshot();
            let token = next.grant(&"c".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let owner = trust.owner_fragment().to_owned();
        let app = test_app(&cfg, crate::Discovery::new(cfg.clone()), trust.clone());
        let (status, _) = call(&app, "POST", "/api/auth/launch", &device, "{}").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(&app, "POST", "/api/auth/launch", "wrong", "{}").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = call(&app, "POST", "/api/auth/launch", &owner, "{}").await;
        assert_eq!(status, StatusCode::OK);
        let code = body["code"].as_str().unwrap().to_owned();
        let login = format!(r#"{{"token":"{code}"}}"#);
        let (status, _) = call(&app, "POST", "/api/auth", "", &login).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&app, "POST", "/api/auth", "", &login).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// The phone checks its token here, and labels the computer with the host
    /// name it answers. Only a caller with a valid token reads the name.
    #[tokio::test]
    async fn the_session_check_names_this_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let token = {
            let mut next = trust.snapshot();
            let token = next.grant(&"b".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let app = test_app(&cfg, crate::Discovery::new(cfg.clone()), trust);
        use tower::util::ServiceExt;
        let ask = |bearer: String| {
            axum::http::Request::builder()
                .uri("/api/session")
                .header("host", "127.0.0.1:8788")
                .header("authorization", format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap()
        };
        let response = router(app.clone()).oneshot(ask(token)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["role"], "device");
        assert_eq!(value["host"], crate::hostname(dir.path()));
        let refused = router(app).oneshot(ask("0".repeat(64))).await.unwrap();
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }

    /// T04 through a browser session cookie. The stream must end long before the 30 second
    /// recheck, with no tick sent.
    #[tokio::test]
    async fn a_revoked_device_session_ends_its_event_stream_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let peer = "b".repeat(64);
        let token = {
            let mut next = trust.snapshot();
            let token = next.grant(&peer);
            trust.commit(next).unwrap();
            token
        };
        let (_, _, session) = trust.admit_bootstrap(Some(&token)).unwrap();
        // A real scan of a busy machine takes longer than the end of the stream.
        let discovery = crate::Discovery::new(cfg.clone());
        discovery.seed(vec![], &[]).await;
        let app = test_app(&cfg, discovery, trust.clone());
        use tower::util::ServiceExt;
        let response = router(app)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/events?session=missing")
                    .header("host", "127.0.0.1:8788")
                    .header("cookie", format!("rc_troll_session={session}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let revoker = trust.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            revoker.deny(&peer).unwrap();
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            axum::body::to_bytes(response.into_body(), 1 << 20),
        )
        .await
        .expect("the stream must end soon after the revocation")
        .unwrap();
    }

    /// The next data chunk of a streaming body, or `None` when the body ends.
    async fn next_data(body: &mut Body) -> Option<axum::body::Bytes> {
        loop {
            let frame = std::future::poll_fn(|cx| {
                axum::body::HttpBody::poll_frame(std::pin::Pin::new(&mut *body), cx)
            })
            .await?;
            if let Ok(data) = frame.expect("the body failed").into_data() {
                return Some(data);
            }
        }
    }

    /// The real router, guard and stream. A device that is revoked while its
    /// stream is open gets no more frames. The stream can only end through the
    /// revocation, because no other stop signal is sent. The clock is paused,
    /// so the 30 second recheck runs at once.
    #[tokio::test(start_paused = true)]
    async fn a_revoked_device_ends_its_event_stream() {
        use std::sync::atomic::AtomicU16;
        use tokio::sync::{Semaphore, watch};
        use tower::util::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.agents.state_dir = dir.path().into();
        let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
        let peer = "a".repeat(64);
        let token = {
            let mut next = trust.snapshot();
            let token = next.grant(&peer);
            trust.commit(next).unwrap();
            token
        };
        // A dropped sender ends the stream at once, so keep both alive.
        let (_stop_sender, stop) = watch::channel(false);
        let (_tick_sender, ticks) = watch::channel(0u64);
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(crate::connect::Connect::new(
                &cfg,
                false,
                trust.clone(),
            ))),
            stop,
            trust: trust.clone(),
            bound_port: AtomicU16::new(0),
            streams: Arc::new(Semaphore::new(4)),
            ticks,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let response = router(app)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/events?session=missing")
                    .header("host", "127.0.0.1:8788")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        // Read the first frame, then revoke. A revocation during the first snapshot
        // would correctly withhold that frame, so it must come after it.
        let mut body = response.into_body();
        let first = next_data(&mut body).await.unwrap();
        assert!(String::from_utf8_lossy(&first).contains("event: state"));
        trust.deny(&peer).unwrap();
        let mut after = Vec::new();
        let ended = tokio::time::timeout(Duration::from_secs(120), async {
            while let Some(data) = next_data(&mut body).await {
                after.extend_from_slice(&data);
            }
        })
        .await;
        assert!(ended.is_ok(), "the stream must end after the revocation");
        let text = String::from_utf8_lossy(&after);
        assert!(
            !text.contains("event: state"),
            "a frame after the revocation: {text}"
        );
    }
}
