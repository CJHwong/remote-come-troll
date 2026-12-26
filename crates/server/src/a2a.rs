//! The entry for agents: a small part of A2A 1.0 with its HTTP+JSON binding. Each session is
//! an agent with an address of its own. The rules for messages are in the use cases.
use crate::{
    auth,
    error::ApiError,
    terminal::messages::{self, Place},
    web::App,
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Query, State, rejection::BytesRejection},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use rc_troll_core::l1_entities::{
    envelope::TaskId,
    failure::Kind,
    task::{State as Progress, Task},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};
use wire::{Moment, Operation, Refusal};

pub mod sign_in;
pub mod wire;

type Shared = Arc<App>;
type Answer = Result<Value, Refusal>;

/// How long a send waits for the end of its task. The client reads the task after that.
const PATIENCE: Duration = Duration::from_secs(110);
const PAUSE: Duration = Duration::from_secs(3);

fn answered(status: StatusCode, body: &Value) -> Response {
    let kind = [(header::CONTENT_TYPE, wire::MEDIA_TYPE)];
    (status, kind, body.to_string()).into_response()
}
impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        answered(status, &self.json())
    }
}
fn respond(answer: Answer) -> Response {
    match answer {
        Ok(body) => answered(StatusCode::OK, &body),
        Err(refusal) => refusal.into_response(),
    }
}

/// A send waits on purpose. Everything else gets the limit of the other routes.
async fn limited(work: impl Future<Output = Answer>) -> Answer {
    timeout(auth::REQUEST_LIMIT, work)
        .await
        .unwrap_or_else(|_| {
            let late = ApiError::new(504, "timeout", "The request took too long. Try again.");
            Err(late.into())
        })
}

/// The name of this server as the client knows it. The guard accepts only a loopback name.
fn server(headers: &HeaderMap) -> &str {
    let host = headers.get(header::HOST);
    host.and_then(|name| name.to_str().ok()).unwrap_or_default()
}

async fn agents(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let list = async {
        Ok(wire::agents(
            &messages::agents(&app).await,
            server(&headers),
        ))
    };
    respond(limited(list).await)
}

async fn card(app: &App, to: &Place, headers: &HeaderMap) -> Answer {
    let agents = messages::agents(app).await;
    let found = agents
        .iter()
        .find(|agent| agent.host == to.host && agent.id == to.session);
    match found {
        Some(agent) => Ok(wire::card(agent, server(headers))),
        None => Err(ApiError::new(404, "not_found", "No such session is live.").into()),
    }
}

/// Nothing happens in this task any more, or only a person can let it go on.
fn settled(task: &Task) -> bool {
    task.state.is_final() || matches!(task.state, Progress::Held(_) | Progress::Waiting(_))
}

/// Work the task out again until it settles. The message is in the pane already, so a
/// failed look is no failure of the send: the client gets the newest known task. The owner
/// can turn the messages off at any time, and from then on no reply goes out.
async fn follow(app: &App, mut task: Task, to: &Place, until: Instant) -> Result<Task, ApiError> {
    let mut stop = app.stop.clone();
    while !settled(&task) && Instant::now() + PAUSE < until {
        tokio::select! { _ = stop.changed() => break, () = tokio::time::sleep(PAUSE) => {} }
        let newer = timeout_at(until, messages::read(app, to, &task.id)).await;
        app.agent_messages()?;
        match newer {
            Ok(Ok(newer)) => task = newer,
            Ok(Err(failure)) => tracing::debug!(code = failure.code, "could not read a task"),
            Err(_) => break,
        }
    }
    Ok(task)
}

async fn send(app: &Shared, to: Place, headers: &HeaderMap, body: &[u8]) -> Answer {
    let until = Instant::now() + PATIENCE;
    let kind = headers.get(header::CONTENT_TYPE);
    wire::check_media_type(kind.and_then(|kind| kind.to_str().ok()))?;
    let (question, waits) = wire::question(body, to.clone())?;
    let mut task = messages::ask(app, question).await?;
    if waits && !matches!(task.state, Progress::Queued(_)) {
        task = follow(app, task, &to, until).await?;
    }
    Ok(json!({"task":wire::task(&task, Moment::now())}))
}

async fn read(app: &App, to: &Place, id: &TaskId) -> Answer {
    // Only the task itself can be missing here. A receiver that is gone ends its task.
    let task = messages::read(app, to, id).await;
    let task = task.map_err(|failure| match failure.kind {
        Kind::Missing => Refusal::no_task(),
        _ => failure.into(),
    })?;
    Ok(wire::task(&task, Moment::now()))
}

fn list(app: &App, to: &Place, query: &HashMap<String, String>) -> Answer {
    let page = wire::page(query)?;
    let tasks = app.tasks.of(&to.host, &to.session);
    Ok(wire::tasks(&tasks, &page, Moment::now()))
}

async fn operate(
    State(app): State<Shared>,
    Path((host, session, path)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
    method: Method,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let to = Place { host, session };
    let operation = wire::operation(method.as_str(), &path);
    let stated = headers.get("a2a-version").and_then(|v| v.to_str().ok());
    let stated = stated.or_else(|| query.get("A2A-Version").map(String::as_str));
    let answer = async {
        // A client reads the card to learn the version.
        if !matches!(operation, Ok(Operation::Card)) {
            wire::check_version(stated)?;
        }
        match operation? {
            Operation::Card => limited(card(&app, &to, &headers)).await,
            Operation::Send => {
                let body = body.map_err(|_| {
                    ApiError::new(413, "too_large", "The request body is too large.")
                })?;
                send(&app, to, &headers, &body).await
            }
            Operation::List => list(&app, &to, &query),
            Operation::Read(id) => limited(read(&app, &to, &id)).await,
            Operation::Cancel(id) => match app.tasks.find(&to.host, &to.session, &id) {
                Some(task) if matches!(task.state, Progress::Queued(_)) => {
                    let body = body.map_err(|_| Refusal::not_cancelable())?;
                    let value: Value =
                        serde_json::from_slice(&body).map_err(|_| Refusal::not_cancelable())?;
                    let sender = wire::sender(&value)?;
                    let stopped = app
                        .tasks
                        .cancel(to.address(), &id, &sender)
                        .ok_or_else(Refusal::not_cancelable)?;
                    app.trust.audit(
                        "agent",
                        "agents.cancel",
                        "allow",
                        &format!(
                            "task={} from={} to={}/{}",
                            id.as_str(),
                            sender,
                            to.host,
                            to.session
                        ),
                    );
                    Ok(wire::task(&stopped, Moment::now()))
                }
                Some(_) => Err(Refusal::not_cancelable()),
                None => Err(Refusal::no_task()),
            },
        }
    };
    respond(answer.await)
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/a2a/agents", get(agents))
        .route("/api/a2a/{host}/{session}/{*operation}", any(operate))
}

#[cfg(test)]
mod tests;
