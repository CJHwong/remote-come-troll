//! Messages from one agent to another: the use cases with the gateways of this server, and
//! one line in the audit log for each action.
use super::{Gateways, safety};
use crate::{
    auth::Context,
    discovery::Session,
    web::{App, Runtime},
};
use rc_troll_core::{
    l1_entities::{
        envelope::TaskId,
        failure::Failure,
        task::{State, Task},
    },
    l2_use_cases::{
        ask_agent::{Address, Ask, ask_agent, drop_task, release_task},
        boundaries,
        list_agents::list_agents,
        read_task::read_task,
    },
};
use std::sync::Arc;

/// A session on a machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub host: String,
    pub session: String,
}
impl Place {
    fn address(&self) -> Address<'_> {
        Address {
            host: &self.host,
            session: &self.session,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Question {
    /// The session that asks. It is always on this machine.
    pub sender: String,
    pub to: Place,
    pub text: String,
    pub request: String,
}

fn gateways(runtime: &Runtime) -> Gateways<'_> {
    Gateways {
        config: &runtime.config,
        discovery: &runtime.discovery,
    }
}

/// What the server decided, and the code and the task for the log.
fn verdict(result: &Result<Task, Failure>) -> (&'static str, String) {
    let task = match result {
        Ok(task) => task,
        Err(failure) => return (failed(failure, "deny"), format!("code={}", failure.code)),
    };
    let (decision, code) = match &task.state {
        State::Held(_) => ("hold", "held"),
        State::Failed(failure) => (failed(failure, "allow"), failure.code),
        _ => ("allow", "ok"),
    };
    (decision, format!("code={code} task={}", task.id.as_str()))
}
/// The text may be in the pane, so this is no clean answer. Otherwise `known` is right.
fn failed(failure: &Failure, known: &'static str) -> &'static str {
    match failure.code {
        "unconfirmed" | "draft_only" => "uncertain",
        _ => known,
    }
}

/// Finish `work` also when the client goes away: the text may be in the pane already.
async fn to_the_end(
    work: impl Future<Output = Result<Task, Failure>> + Send + 'static,
) -> Result<Task, Failure> {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        tracing::error!(%error, "a message between agents did not finish");
        Err(Failure::unconfirmed("the server hit an internal error"))
    })
}

pub async fn agents(app: &App) -> Vec<boundaries::Session<Session>> {
    let runtime = app.runtime.borrow().clone();
    list_agents(&gateways(&runtime)).await
}

pub async fn read(app: &App, to: &Place, id: &TaskId) -> Result<Task, Failure> {
    let runtime = app.runtime.borrow().clone();
    let gateways = gateways(&runtime);
    read_task(&gateways, &app.transcripts, &app.tasks, to.address(), id).await
}

pub async fn ask(app: &Arc<App>, question: Question) -> Result<Task, Failure> {
    let app = app.clone();
    to_the_end(async move {
        let runtime = app.runtime.borrow().clone();
        let ask = Ask {
            from: Address {
                host: "Local",
                session: &question.sender,
            },
            to: question.to.address(),
            text: &question.text,
            request: &question.request,
            number: rand::random(),
        };
        let (gateways, safety) = (gateways(&runtime), safety(&runtime.config));
        let result = ask_agent(&gateways, &app.transcripts, &safety, &app.tasks, ask).await;
        let (decision, outcome) = verdict(&result);
        let Place { host, session } = &question.to;
        let detail = format!("{outcome} from={} to={host}/{session}", question.sender);
        app.trust.audit("agent", "agents.ask", decision, &detail);
        result
    })
    .await
}

fn record(
    app: &App,
    who: Context,
    action: &str,
    to: &Place,
    id: &TaskId,
    result: &Result<Task, Failure>,
) {
    let (decision, outcome) = verdict(result);
    // A refused task has no id in the outcome.
    let task = if result.is_err() {
        format!(" task={}", id.as_str())
    } else {
        String::new()
    };
    let detail = format!("{outcome}{task} to={}/{}", to.host, to.session);
    app.trust.record(who, action, decision, &detail);
}

pub async fn release(app: &Arc<App>, who: Context, to: Place, id: TaskId) -> Result<Task, Failure> {
    let app = app.clone();
    to_the_end(async move {
        let runtime = app.runtime.borrow().clone();
        let (gateways, safety) = (gateways(&runtime), safety(&runtime.config));
        let (store, tasks) = (&app.transcripts, &app.tasks);
        let result = release_task(&gateways, store, &safety, tasks, to.address(), &id).await;
        record(&app, who, "agents.release", &to, &id, &result);
        result
    })
    .await
}

pub fn discard(app: &App, who: Context, to: &Place, id: &TaskId) -> Result<Task, Failure> {
    let runtime = app.runtime.borrow().clone();
    let result = drop_task(&gateways(&runtime), &app.tasks, to.address(), id);
    record(app, who, "agents.drop", to, id, &result);
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rc_troll_core::l1_entities::{failure::Kind, rights::Rights, task::Party};
    use std::time::{Duration, Instant};

    pub(crate) fn task(state: State) -> Task {
        let party = |session: &str| Party {
            host: "Local".into(),
            session: session.into(),
            title: String::new(),
            agent: "claude".into(),
            rights: Rights::Full,
        };
        Task {
            id: TaskId::from_number(7),
            from: party("s-11"),
            to: party("s-22"),
            step: 1,
            text: "secret words".into(),
            state,
            mixed: false,
            made: Instant::now(),
            changed: Instant::now(),
        }
    }

    #[test]
    fn the_log_tells_a_clean_answer_from_an_uncertain_one() {
        let failure = |code| Failure::new(Kind::Conflict, code, "secret words");
        for (result, decision, outcome) in [
            (Ok(task(State::Sent)), "allow", "code=ok task=00000007"),
            (
                Ok(task(State::Held("why"))),
                "hold",
                "code=held task=00000007",
            ),
            (
                Ok(task(State::Failed(failure("unconfirmed")))),
                "uncertain",
                "code=unconfirmed task=00000007",
            ),
            (Err(failure("draft_only")), "uncertain", "code=draft_only"),
            (Err(failure("busy")), "deny", "code=busy"),
        ] {
            assert_eq!(verdict(&result), (decision, outcome.to_owned()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_leaves_does_not_stop_the_work() {
        let (finish, finished) = tokio::sync::oneshot::channel();
        let work = to_the_end(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            finish.send(()).expect("the test waits");
            Ok(task(State::Sent))
        });
        let left = tokio::time::timeout(Duration::from_secs(1), work).await;
        assert!(left.is_err());
        finished.await.expect("the work was cut");
    }

    #[tokio::test]
    async fn work_that_breaks_is_uncertain() {
        let result = to_the_end(async { panic!("boom") }).await;
        assert_eq!(result.unwrap_err().code, "unconfirmed");
    }
}
