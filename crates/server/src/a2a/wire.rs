//! The words of A2A 1.0 (HTTP+JSON binding): from core types to JSON, and from JSON to a
//! request. Only pure functions, so a test can compare a whole answer.
use crate::{
    discovery::{Session, valid_id},
    error::ApiError,
    terminal::messages::{Place, Question},
};
use rc_troll_core::{
    l1_entities::{
        envelope::TaskId,
        failure::Failure,
        task::{State, Task},
        turns::Reply,
    },
    l2_use_cases::boundaries::{self, Activity},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub type Agent = boundaries::Session<Session>;
type Query = HashMap<String, String>;

pub const MEDIA_TYPE: &str = "application/a2a+json";
const VERSION: &str = "1.0";
const SENDER: &str = "urn:rc-troll:sender:v1";
const STANDARD: &str = "a2a-protocol.org";
const OWN: &str = "rc-troll";
const LARGEST_PAGE: usize = 100;
const USUAL_PAGE: usize = 50;

/// One moment on both clocks. A task knows only the steady one, and a client reads the other.
#[derive(Clone, Copy)]
pub struct Moment {
    pub steady: Instant,
    /// Milliseconds since 1970.
    pub unix: i64,
}
impl Moment {
    pub fn now() -> Self {
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            steady: Instant::now(),
            unix: unix.as_millis() as i64,
        }
    }
    pub fn unix_of(&self, at: Instant) -> i64 {
        self.unix - self.steady.saturating_duration_since(at).as_millis() as i64
    }
}

fn timestamp(milliseconds: i64) -> String {
    let seconds = milliseconds.div_euclid(1000);
    let at = time::OffsetDateTime::from_unix_timestamp(seconds)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        milliseconds.rem_euclid(1000)
    )
}

/// Why a request gets no answer.
#[derive(Debug)]
pub struct Refusal {
    pub status: u16,
    domain: &'static str,
    reason: String,
    message: String,
    detail: String,
}
impl Refusal {
    /// A reason that A2A itself names.
    fn standard(reason: &str, message: &str) -> Self {
        Self {
            status: 400,
            domain: STANDARD,
            reason: reason.into(),
            message: message.into(),
            detail: String::new(),
        }
    }
    fn invalid(message: &str) -> Self {
        ApiError::new(400, "invalid_request", message).into()
    }
    pub fn no_task() -> Self {
        Self {
            status: 404,
            ..Self::standard(
                "TASK_NOT_FOUND",
                "This session has no such task. The server forgets a task after some time and at a restart.",
            )
        }
    }
    pub fn not_cancelable() -> Self {
        Self::standard(
            "TASK_NOT_CANCELABLE",
            "Only the sender can cancel a queued task.",
        )
    }
    pub fn json(&self) -> Value {
        let status = match (self.status, self.domain) {
            (400, STANDARD) if self.reason != "CONTENT_TYPE_NOT_SUPPORTED" => "FAILED_PRECONDITION",
            (400 | 413, _) => "INVALID_ARGUMENT",
            (401, _) => "UNAUTHENTICATED",
            (403, _) => "PERMISSION_DENIED",
            (404, _) => "NOT_FOUND",
            (409, _) => "FAILED_PRECONDITION",
            (429, _) => "RESOURCE_EXHAUSTED",
            (502 | 503, _) => "UNAVAILABLE",
            (504, _) => "DEADLINE_EXCEEDED",
            _ => "INTERNAL",
        };
        let mut why = json!({"@type":"type.googleapis.com/google.rpc.ErrorInfo",
            "reason":self.reason,"domain":self.domain});
        if !self.detail.is_empty() {
            why["metadata"] = json!({"detail":self.detail});
        }
        json!({"error":{"code":self.status,"status":status,"message":self.message,"details":[why]}})
    }
}
impl From<ApiError> for Refusal {
    fn from(error: ApiError) -> Self {
        Self {
            status: error.status,
            domain: OWN,
            reason: error.code.to_ascii_uppercase(),
            message: error.message,
            detail: error.detail,
        }
    }
}
impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        ApiError::from(failure).into()
    }
}

/// What a client asks of one agent.
#[derive(Debug, PartialEq)]
pub enum Operation {
    Card,
    Send,
    Read(TaskId),
    List,
    Cancel(TaskId),
}

/// The method and the path below the address of the agent.
pub fn operation(method: &str, path: &str) -> Result<Operation, Refusal> {
    let unsupported = || {
        Err(Refusal::standard(
            "UNSUPPORTED_OPERATION",
            "This server does not offer this operation. Read the task again to follow it.",
        ))
    };
    let task = |id: &str| TaskId::read(id).ok_or_else(Refusal::no_task);
    match (method, path) {
        ("GET", ".well-known/agent-card.json") => return Ok(Operation::Card),
        ("POST", "message:send") => return Ok(Operation::Send),
        ("GET", "tasks") => return Ok(Operation::List),
        ("POST", "message:stream") | ("GET", "extendedAgentCard") => return unsupported(),
        _ => {}
    }
    let Some(rest) = path.strip_prefix("tasks/") else {
        return Err(unknown_path());
    };
    if rest.contains("/pushNotificationConfigs") {
        return Err(no_push());
    }
    // The definition file of A2A names GET for a subscription, and its text names POST.
    match (method, rest.split_once(':')) {
        ("GET", None) => task(rest).map(Operation::Read),
        ("POST", Some((id, "cancel"))) => task(id).map(Operation::Cancel),
        ("GET" | "POST", Some((_, "subscribe"))) => unsupported(),
        _ => Err(unknown_path()),
    }
}

fn unknown_path() -> Refusal {
    ApiError::new(404, "unknown_path", "This is not an address of A2A.").into()
}

fn no_push() -> Refusal {
    Refusal::standard(
        "PUSH_NOTIFICATION_NOT_SUPPORTED",
        "This server sends no notification. Read the task again to follow it.",
    )
}

/// `stated` is the header or the query value. A client without one speaks an older version.
pub fn check_version(stated: Option<&str>) -> Result<(), Refusal> {
    if stated == Some(VERSION) {
        return Ok(());
    }
    Err(Refusal::standard(
        "VERSION_NOT_SUPPORTED",
        "Send the header A2A-Version: 1.0.",
    ))
}

pub fn check_media_type(stated: Option<&str>) -> Result<(), Refusal> {
    let name = stated.and_then(|value| value.split(';').next());
    let name = name.map(|name| name.trim().to_ascii_lowercase());
    if matches!(name.as_deref(), Some(MEDIA_TYPE | "application/json")) {
        return Ok(());
    }
    Err(Refusal::standard(
        "CONTENT_TYPE_NOT_SUPPORTED",
        "Send the request as application/a2a+json.",
    ))
}

pub(super) fn sender(message: &Value) -> Result<String, Refusal> {
    let id = message["metadata"][SENDER]["session"].as_str();
    let id = id.filter(|id| id.len() <= 128 && valid_id(id));
    let id = id.ok_or_else(|| {
        ApiError::new(
            400,
            "no_sender",
            format!("Name the sending session in message.metadata[\"{SENDER}\"].session."),
        )
    })?;
    Ok(id.to_owned())
}

fn only_text(message: &Value) -> Result<String, Refusal> {
    let Some([part]) = message["parts"].as_array().map(Vec::as_slice) else {
        return Err(Refusal::invalid("A message needs exactly one part."));
    };
    let text = part["text"].as_str().ok_or_else(|| {
        Refusal::standard(
            "CONTENT_TYPE_NOT_SUPPORTED",
            "A message can carry only text.",
        )
    })?;
    Ok(text.to_owned())
}

/// The message in the body of a send, and whether the client waits for its end.
pub fn question(body: &[u8], to: Place) -> Result<(Question, bool), Refusal> {
    let body: Value = serde_json::from_slice(body)
        .map_err(|_| Refusal::invalid("The request body must be JSON."))?;
    let (message, configuration) = (&body["message"], &body["configuration"]);
    if !configuration["taskPushNotificationConfig"].is_null() {
        return Err(no_push());
    }
    if !message["taskId"].is_null() {
        return Err(Refusal::standard(
            "UNSUPPORTED_OPERATION",
            "A task takes no second message. Send a new one without taskId.",
        ));
    }
    let context = &message["contextId"];
    if !context.is_null() && context.as_str() != Some(&to.session) {
        return Err(Refusal::invalid(
            "contextId must be the id of the receiving session.",
        ));
    }
    let request = message["messageId"].as_str().unwrap_or_default();
    if request.is_empty() {
        return Err(Refusal::invalid("message.messageId is required."));
    }
    let waits = match &configuration["returnImmediately"] {
        Value::Null | Value::Bool(false) => true,
        Value::Bool(true) => false,
        _ => {
            return Err(Refusal::invalid("returnImmediately must be true or false."));
        }
    };
    let queue_seconds = match &message["metadata"][SENDER]["queueSeconds"] {
        Value::Null => 0,
        v => v
            .as_u64()
            .filter(|n| *n <= 3600)
            .ok_or_else(|| Refusal::invalid("queueSeconds must be 0 through 3600."))?,
    };
    let question = Question {
        queue_seconds,
        sender: sender(message)?,
        text: only_text(message)?,
        request: request.to_owned(),
        to,
    };
    Ok((question, waits))
}

/// Which part of the task list a client wants.
#[derive(Debug, PartialEq)]
pub struct Page {
    size: usize,
    start: usize,
    artifacts: bool,
}

pub fn page(query: &Query) -> Result<Page, Refusal> {
    // A filter that does nothing would look like an answer.
    if ["contextId", "status", "statusTimestampAfter"]
        .iter()
        .any(|filter| query.contains_key(*filter))
    {
        return Err(Refusal::standard(
            "UNSUPPORTED_OPERATION",
            "This server cannot filter the list of tasks.",
        ));
    }
    let number = |name: &str, usual: usize| match query.get(name).filter(|text| !text.is_empty()) {
        Some(text) => text
            .parse()
            .map_err(|_| Refusal::invalid(&format!("{name} is not valid."))),
        None => Ok(usual),
    };
    let size = number("pageSize", USUAL_PAGE)?;
    if !(1..=LARGEST_PAGE).contains(&size) {
        return Err(Refusal::invalid("pageSize must be from 1 to 100."));
    }
    Ok(Page {
        size,
        start: number("pageToken", 0)?,
        artifacts: query.get("includeArtifacts").is_some_and(|v| v == "true"),
    })
}

pub fn tasks(tasks: &[Task], page: &Page, now: Moment) -> Value {
    let shown = tasks.iter().skip(page.start).take(page.size);
    let rows = shown.map(|one| {
        let mut row = task(one, now);
        if let Some(fields) = row.as_object_mut().filter(|_| !page.artifacts) {
            fields.remove("artifacts");
        }
        row
    });
    let end = page.start.saturating_add(page.size);
    let next = if end < tasks.len() {
        end.to_string()
    } else {
        String::new()
    };
    json!({"tasks":rows.collect::<Vec<_>>(),"nextPageToken":next,"pageSize":page.size,"totalSize":tasks.len()})
}

/// The words of a state that has some, and its code.
fn remark(task: &Task) -> Option<(String, Option<&'static str>)> {
    let said = |reply: &Option<Reply>| reply.as_ref().map(|reply| (reply.text.clone(), None));
    match &task.state {
        State::Canceled | State::Queued(_) | State::Sent | State::Done(_) => None,
        State::Working(words) | State::Waiting(words) => said(words),
        State::Failed(failure) | State::Rejected(failure) => {
            Some((failure.message.clone(), Some(failure.code)))
        }
        State::Held(why) => {
            let to = &task.to;
            let text = format!(
                "{why} The user must open the session \"{}\" ({}/{}) in the console, and release or drop the message there.",
                to.title, to.host, to.session
            );
            Some((text, Some("held")))
        }
    }
}

pub fn task(task: &Task, now: Moment) -> Value {
    let (id, context) = (task.id.as_str(), &task.to.session);
    let state = match task.state {
        State::Held(_) => "TASK_STATE_AUTH_REQUIRED",
        State::Canceled => "TASK_STATE_CANCELED",
        State::Queued(_) | State::Sent => "TASK_STATE_SUBMITTED",
        State::Working(_) => "TASK_STATE_WORKING",
        State::Waiting(_) => "TASK_STATE_INPUT_REQUIRED",
        State::Done(_) => "TASK_STATE_COMPLETED",
        State::Failed(_) => "TASK_STATE_FAILED",
        State::Rejected(_) => "TASK_STATE_REJECTED",
    };
    let mut status = json!({"state":state,"timestamp":timestamp(now.unix_of(task.changed))});
    if let Some((text, code)) = remark(task) {
        status["message"] = json!({"messageId":format!("{id}-status"),"taskId":id,"contextId":context,
            "role":"ROLE_AGENT","parts":[{"text":text}]});
        if let Some(code) = code {
            status["message"]["metadata"] = json!({"code":code});
        }
    }
    let mut value = json!({"id":id,"contextId":context,"status":status});
    if matches!(task.state, State::Queued(_)) {
        value["metadata"] = json!({"queued":true});
    }
    if let State::Done(reply) = &task.state {
        value["artifacts"] = json!([{"artifactId":"reply","parts":[{"text":reply.text}],
            "metadata":{"mixed":task.mixed,"truncated":reply.truncated}}]);
    }
    value
}

fn encoded(name: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
    name.bytes()
        .map(|byte| {
            if plain(byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// `server` is the name that the client used, such as `127.0.0.1:8787`.
fn address(server: &str, agent: &Agent) -> String {
    let (host, session) = (encoded(&agent.host), encoded(&agent.id));
    format!("http://{server}/api/a2a/{host}/{session}")
}

fn activity(agent: &Agent) -> &'static str {
    match agent.activity {
        _ if agent.offline => "offline",
        Activity::Idle => "idle",
        Activity::Busy => "busy",
        Activity::Waiting => "waiting",
        Activity::Unknown => "unknown",
    }
}

/// The list has only sessions whose agent this version knows.
fn agent_name(agent: &Agent) -> &'static str {
    agent.agent.map_or("unknown", |gateway| gateway.name())
}

pub fn agents(agents: &[Agent], server: &str) -> Value {
    let rows = agents.iter().map(|agent| {
        json!({"host":agent.host,"session":agent.id,"title":agent.title,"agent":agent_name(agent),
            "state":activity(agent),"folder":agent.folder,
            "card":format!("{}/.well-known/agent-card.json", address(server, agent))})
    });
    json!({"agents":rows.collect::<Vec<_>>()})
}

pub fn card(agent: &Agent, server: &str) -> Value {
    let about = format!("A {} session on {}.", agent_name(agent), agent.host);
    let name = if agent.title.is_empty() {
        &agent.id
    } else {
        &agent.title
    };
    json!({"name":name,"description":about,"version":env!("CARGO_PKG_VERSION"),
        "supportedInterfaces":[{"url":address(server, agent),"protocolBinding":"HTTP+JSON","protocolVersion":VERSION}],
        "capabilities":{"streaming":false,"pushNotifications":false,"extendedAgentCard":false,
            "extensions":[{"uri":SENDER,"description":"Names the session that sends the message.","required":true}]},
        "securitySchemes":{"agent":{"httpAuthSecurityScheme":{"scheme":"Bearer"}}},
        "securityRequirements":[{"schemes":{"agent":{"list":[]}}}],
        "defaultInputModes":["text/plain"],"defaultOutputModes":["text/plain"],
        "skills":[{"id":"ask","name":"Ask","description":"Send a request to this session and get its answer.","tags":["coding"]}]})
}

#[cfg(test)]
mod tests;
