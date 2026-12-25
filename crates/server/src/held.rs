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
    task::{State as Progress, Task},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

/// Write the number of held messages into the rows of their receivers.
pub fn count(app: &App, rows: &mut [Value]) {
    if app.agent_messages().is_ok() {
        mark(&app.tasks.held(), rows);
    }
}

fn mark(held: &[(String, String)], rows: &mut [Value]) {
    for row in rows {
        let here = |place: &&(String, String)| row["host"] == place.0 && row["id"] == place.1;
        let number = held.iter().filter(here).count();
        if number > 0 {
            row["held"] = json!(number);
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
        Some("release") => arrived(messages::release(&app, context, to, task).await?)?,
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
