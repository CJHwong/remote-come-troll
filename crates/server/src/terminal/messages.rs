//! Messages from one agent to another: the use cases with the gateways of this server, and
//! one line in the audit log for each action.
use super::{Gateways, safety};
use crate::{
    auth::Context,
    discovery::{Scope, Session},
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
    pub(crate) fn address(&self) -> Address<'_> {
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
    pub queue_seconds: u64,
}

fn gateways(runtime: &Runtime) -> Gateways<'_> {
    Gateways {
        config: &runtime.config,
        discovery: &runtime.discovery,
        scope: Scope::Agents,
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
            queue: (question.queue_seconds > 0)
                .then(|| std::time::Duration::from_secs(question.queue_seconds)),
        };
        let (gateways, safety) = (gateways(&runtime), safety(&runtime.config));
        let expected = TaskId::from_number(ask.number);
        let result = ask_agent(&gateways, &app.transcripts, &safety, &app.tasks, ask).await;
        if let Ok(task) = &result
            && task.id == expected
            && matches!(task.state, State::Queued(_))
        {
            tokio::spawn(dispatch(app.clone(), task.clone()));
        }
        let (decision, outcome) = verdict(&result);
        let Place { host, session } = &question.to;
        let detail = format!("{outcome} from={} to={host}/{session}", question.sender);
        app.trust.audit("agent", "agents.ask", decision, &detail);
        if decision == "hold"
            && let Err(error) = runtime.discovery.show(host, session)
        {
            tracing::warn!(%error, "could not bring back the row of a held message");
        }
        result
    })
    .await
}

/// Go on with the messages that waited when the last server ended. Each one gets every check
/// again.
pub fn resume(app: &Arc<App>) {
    let queued = app.tasks.queued();
    if !queued.is_empty() {
        tracing::info!(count = queued.len(), "messages between agents still wait");
    }
    for task in queued {
        tokio::spawn(dispatch(app.clone(), task));
    }
}

async fn dispatch(app: Arc<App>, mut task: Task) {
    use rc_troll_core::l2_use_cases::ask_agent::retry_queued;
    let mut stop = app.stop.clone();
    let mut changes = app.runtime.subscribe();
    let runtime = changes.borrow().clone();
    let host = task.to.host.clone();
    let session = task.to.session.clone();
    let addr = Address {
        host: &host,
        session: &session,
    };
    loop {
        let Some(current) = app.tasks.find(&host, &session, &task.id) else {
            return;
        };
        let State::Queued(until) = current.state else {
            return;
        };
        let wait = until
            .saturating_duration_since(std::time::Instant::now())
            .min(std::time::Duration::from_secs(5));
        tokio::select! {
            _=tokio::time::sleep(wait)=>{},
            _=stop.changed()=>return,
            _=changes.changed()=> {
                let _=app.tasks.cancel(addr,&task.id,&task.from.session);
                return;
            }
        }
        if app.tasks.first_queued(addr).as_ref() != Some(&task.id) {
            continue;
        }
        let result = retry_queued(
            &gateways(&runtime),
            &app.transcripts,
            &safety(&runtime.config),
            &app.tasks,
            &task,
            || {
                !*stop.borrow()
                    && app.agent_messages().is_ok()
                    && !changes.has_changed().unwrap_or(true)
            },
        )
        .await;
        if let Ok(next) = &result
            && matches!(next.state, State::Queued(_))
        {
            task = next.clone();
            continue;
        }
        let (decision, outcome) = verdict(&result);
        app.trust.audit(
            "agent",
            "agents.dispatch",
            decision,
            &format!("{outcome} from={} to={host}/{session}", task.from.session),
        );
        if decision == "hold" {
            let _ = runtime.discovery.show(&host, &session);
        }
        return;
    }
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
    // A refused task has no id in the outcome, and nobody may know its sender.
    let (task, sender) = match result {
        Ok(task) => (String::new(), Some(task.from.session.clone())),
        Err(_) => {
            let known = app.tasks.find(&to.host, &to.session, id);
            let sender = known.map(|task| task.from.session);
            (format!(" task={}", id.as_str()), sender)
        }
    };
    let from = sender.map_or_else(String::new, |sender| format!(" from={sender}"));
    let detail = format!("{outcome}{task}{from} to={}/{}", to.host, to.session);
    app.trust.record(who, action, decision, &detail);
}

/// `seen` names the rights of the receiver on the card that the user read.
pub async fn release(
    app: &Arc<App>,
    who: Context,
    to: Place,
    id: TaskId,
    seen: String,
) -> Result<Task, Failure> {
    let app = app.clone();
    to_the_end(async move {
        let runtime = app.runtime.borrow().clone();
        let (gateways, safety) = (gateways(&runtime), safety(&runtime.config));
        let (store, tasks) = (&app.transcripts, &app.tasks);
        let at = to.address();
        let result = release_task(&gateways, store, &safety, tasks, at, &id, &seen).await;
        record(&app, who, "agents.release", &to, &id, &result);
        result
    })
    .await
}

pub fn discard(app: &App, who: Context, to: &Place, id: &TaskId) -> Result<Task, Failure> {
    let result = drop_task(&app.tasks, to.address(), id);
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

    /// The log must tell whose message the user let go or threw away.
    #[tokio::test]
    async fn a_decision_is_in_the_log_with_its_sender() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.agents.state_dir = folder.path().into();
        let trust = Arc::new(crate::auth::Trust::open(folder.path()).unwrap());
        let discovery = crate::Discovery::new(config.clone());
        let app = crate::web::tests::test_app(&config, discovery, trust);
        let (to, id) = (
            Place {
                host: "Local".into(),
                session: "s-22".into(),
            },
            TaskId::from_number(7),
        );
        let owner = Context {
            role: crate::auth::Role::Owner,
            request_id: 7,
            device: None,
        };
        let done = Ok(task(State::Sent));
        record(&app, owner, "agents.release", &to, &id, &done);
        let unknown = Err(Failure::new(Kind::Missing, "not_found", "secret words"));
        record(&app, owner, "agents.drop", &to, &id, &unknown);
        let log = std::fs::read_to_string(folder.path().join("logs/audit.log")).unwrap();
        for line in [
            "code=ok task=00000007 from=s-11 to=Local/s-22",
            "code=not_found task=00000007 to=Local/s-22",
        ] {
            assert!(log.contains(line), "{line} is not in {log}");
        }
        assert!(!log.contains("secret words"));
    }

    #[tokio::test]
    async fn work_that_breaks_is_uncertain() {
        let result = to_the_end(async { panic!("boom") }).await;
        assert_eq!(result.unwrap_err().code, "unconfirmed");
    }
}
