//! The messages from agents that wait for the user, for the page of the console.
use crate::{
    a2a::wire::Moment,
    auth::Context,
    error::{ApiError, Result},
    terminal::messages::{self, Place},
    web::{App, object, validate_id},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State},
};
use rc_troll_core::l1_entities::{
    envelope::TaskId,
    failure::Failure,
    task::{Party, State as Progress, Task},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

/// Name the held messages in the rows of their receivers.
pub fn mark(app: &App, rows: &mut [Value]) {
    if app.agent_messages().is_ok() {
        add(&app.tasks.held(), rows);
    }
}

/// Let the held messages call the phone. Nobody else tells the user that one waits.
pub fn call(app: &App, rows: &mut [Value]) {
    if app.agent_messages().is_ok() {
        ring(&app.tasks.held(), rows);
    }
}

/// The phone sounds once for each new mark, so the mark names the newest message: the user reads
/// the oldest first, and the rest must not sound again. A time would jump by a second between two
/// frames. A question of the session itself comes first, as on the page.
fn ring(held: &[(TaskId, Party)], rows: &mut [Value]) {
    for row in rows.iter_mut().filter(|row| row["kind"] != "needs") {
        let here = |(_, to): &&(TaskId, Party)| row["host"] == to.host && row["id"] == to.session;
        let Some((task, _)) = held.iter().rev().find(here) else {
            continue;
        };
        row["mark"] = json!({"task":task.as_str()});
        row["kind"] = "needs".into();
        row["detail"] = "message".into();
    }
}

/// The page reads the messages again when this list changes, so it has the mode too.
fn add(held: &[(TaskId, Party)], rows: &mut [Value]) {
    for row in rows {
        let here = |(_, to): &&(TaskId, Party)| row["host"] == to.host && row["id"] == to.session;
        let messages: Vec<_> = held
            .iter()
            .filter(here)
            .map(|(task, to)| json!({"task":task.as_str(),"receiverMode":to.rights.name()}))
            .collect();
        if !messages.is_empty() {
            row["held"] = messages.into();
        }
    }
}

fn row(task: &Task, now: Moment) -> Option<Value> {
    let Progress::Held(reason) = task.state else {
        return None;
    };
    let from = &task.from;
    Some(
        json!({"task":task.id.as_str(),"sender":{"title":from.title,"agent":from.agent,
        "host":from.host,"session":from.session},"text":task.text,"step":task.step,
        "senderMode":from.rights.name(),"receiverMode":task.to.rights.name(),
        "reason":reason,"time":now.unix_of(task.made)}),
    )
}

fn place(id: String, host: Option<&str>) -> Result<Place> {
    validate_id(&id)?;
    let host = host
        .filter(|host| !host.is_empty())
        .ok_or_else(|| ApiError::new(400, "host", "The host of the session is required."))?;
    Ok(Place {
        host: host.into(),
        session: id,
    })
}

pub async fn list(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    app.agent_messages()?;
    let to = place(id, query.get("host").map(String::as_str))?;
    let (tasks, now) = (app.tasks.of(&to.host, &to.session), Moment::now());
    let rows = tasks.iter().filter_map(|task| row(task, now));
    Ok(Json(json!({"held":rows.collect::<Vec<_>>()})))
}

/// The user let the message go, but it did not arrive for sure. The page must say so.
fn arrived(task: Task) -> std::result::Result<(), Failure> {
    match task.state {
        Progress::Failed(failure) => Err(failure),
        _ => Ok(()),
    }
}

pub async fn decide(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Extension(context): Extension<Context>,
    body: Bytes,
) -> Result<Json<Value>> {
    app.agent_messages()?;
    let request = object(&body)?;
    let to = place(id, request["expectedHost"].as_str())?;
    let task = request["task"]
        .as_str()
        .and_then(TaskId::read)
        .ok_or_else(|| ApiError::new(400, "task", "task is required"))?;
    match request["action"].as_str() {
        Some("release") => {
            let seen = request["receiverMode"]
                .as_str()
                .ok_or_else(|| ApiError::new(400, "receiverMode", "receiverMode is required"))?;
            arrived(messages::release(&app, context, to, task, seen.into()).await?)?
        }
        Some("drop") => {
            messages::discard(&app, context, &to, &task)?;
        }
        _ => {
            return Err(ApiError::new(
                400,
                "action",
                "action must be release or drop",
            ));
        }
    }
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests;
