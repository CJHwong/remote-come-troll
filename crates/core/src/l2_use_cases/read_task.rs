//! What became of a message to an agent. There is no worker in the background: the answer is
//! worked out from the transcript and the client when somebody asks.
use super::{
    boundaries::{Activity, ClockGateway, ConversationGateway, Session, SessionGateway},
    tasks::{Tasks, unknown_task},
};
use crate::l1_entities::{
    envelope::TaskId,
    failure::{Failure, Kind},
    task::{Address, State, Task},
    turns::{Course, Phase, Reply},
};
use std::time::Duration;

/// A free client that did not show a message after this time never got it.
const ARRIVAL: Duration = Duration::from_secs(60);
/// A free client that writes nothing for this time has no more records for the turn.
const SETTLED: Duration = Duration::from_secs(10);

pub async fn read_task<Gateways, Conversations>(
    gateways: &Gateways,
    conversations: &Conversations,
    tasks: &Tasks,
    to: Address<'_>,
    id: &TaskId,
) -> Result<Task, Failure>
where
    Gateways: SessionGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    let known = tasks.find(to.host, to.session, id);
    let task = known.ok_or_else(unknown_task)?;
    if task.state.is_final() {
        return Ok(task);
    }
    // An error here means that no list has the session.
    let row = gateways.find(to.session, Some(to.host)).await.ok();
    let mut outcome = work_out(gateways, conversations, &task, row.as_ref()).await?;
    if outcome.state.is_final() {
        // The row above can be some seconds old, and a final state never changes again.
        let row = gateways.find_now(to.session, to.host).await.ok();
        outcome = work_out(gateways, conversations, &task, row.as_ref()).await?;
    }
    tasks.change(to, id, outcome.state, outcome.mixed)
}

/// The state of a task as the transcript and the client show it.
pub(super) struct Outcome {
    pub state: State,
    pub mixed: bool,
}

/// `session` is nothing when no list has it any more.
pub(super) async fn work_out<Gateways, Conversations>(
    gateways: &Gateways,
    conversations: &Conversations,
    task: &Task,
    session: Option<&Session<Gateways::Row>>,
) -> Result<Outcome, Failure>
where
    Gateways: SessionGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    let alone = |state| Outcome {
        state,
        mixed: false,
    };
    let Some(session) = session else {
        return Ok(alone(closed(&task.state)));
    };
    if session.offline {
        return Ok(alone(task.state.clone()));
    }
    let seen = conversations.seen(session, &task.id).await?;
    let Some(course) = &seen.course else {
        let age = gateways.now().duration_since(task.changed);
        return Ok(alone(not_seen(&task.state, session.activity, age)));
    };
    Ok(Outcome {
        state: followed(course, session.activity, seen.quiet),
        mixed: course.mixed,
    })
}

/// The session is gone, so nothing can come after the words it said.
fn closed(state: &State) -> State {
    let words = match state {
        State::Working(words) | State::Waiting(words) => words.clone(),
        _ => None,
    };
    let failure = || {
        let message = "The session ended before it gave an answer.";
        State::Failed(Failure::new(Kind::Conflict, "closed", message))
    };
    words.map_or_else(failure, State::Done)
}

/// The transcript does not have the message.
fn not_seen(state: &State, activity: Activity, age: Duration) -> State {
    let lost = *state == State::Sent && activity == Activity::Idle && age >= ARRIVAL;
    if lost {
        return State::Failed(Failure::unconfirmed(
            "the transcript does not show the message",
        ));
    }
    state.clone()
}

/// The transcript has the message, and tells how its turn goes.
fn followed(course: &Course, activity: Activity, quiet: Duration) -> State {
    let words = course.words.clone();
    let settled = activity == Activity::Idle && quiet >= SETTLED;
    match course.phase {
        Phase::Queued => State::Sent,
        Phase::Stopped => State::Failed(interrupted()),
        Phase::Failed => State::Failed(Failure::new(
            Kind::Broken,
            "api",
            "The other agent got an error from its model and stopped.",
        )),
        Phase::Closed => finished(words),
        _ if activity == Activity::Waiting => State::Waiting(words),
        Phase::Ended if activity != Activity::Busy => finished(words),
        // Some clients leave no record when a person stops a turn before its first word.
        Phase::Running if settled => match words {
            Some(words) => State::Done(words),
            None => State::Failed(interrupted()),
        },
        Phase::Running | Phase::Resting | Phase::Ended => State::Working(words),
    }
}

fn interrupted() -> Failure {
    Failure::new(
        Kind::Conflict,
        "interrupted",
        "A person stopped the other agent before it gave an answer.",
    )
}

fn finished(words: Option<Reply>) -> State {
    let failure = || {
        let message = "The other agent ended its turn without a word.";
        State::Failed(Failure::new(Kind::Conflict, "no_answer", message))
    };
    words.map_or_else(failure, State::Done)
}

#[cfg(test)]
mod tests;
