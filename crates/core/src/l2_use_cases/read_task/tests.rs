use super::*;
use crate::{
    l1_entities::{rights::Rights, task::Party},
    l2_use_cases::stand_ins::{Console, Transcripts, run},
};
use std::time::Instant;

const TO: Address<'static> = Address {
    host: "Local",
    session: "s1",
};

fn words(text: &str) -> Option<Reply> {
    Some(Reply {
        text: text.into(),
        truncated: false,
    })
}
fn code(state: &State) -> &'static str {
    match state {
        State::Failed(failure) => failure.code,
        State::Sent => "sent",
        State::Working(None) => "working",
        State::Working(Some(_)) => "working, with words",
        State::Waiting(_) => "waiting",
        State::Done(_) => "done",
        State::Queued(_) | State::Canceled | State::Held(_) | State::Rejected(_) => "other",
    }
}

/// One line for each thing that a transcript and a client can show together.
#[test]
fn the_phase_and_the_client_give_the_state_together() {
    use Activity::{Busy, Idle, Unknown, Waiting};
    use Phase::{Closed, Ended, Failed, Faltered, Queued, Resting, Running, Stopped};
    let said = || words("Port 80.");
    let (now, later) = (Duration::ZERO, SETTLED);
    for (phase, words, activity, quiet, expected) in [
        (Queued, None, Busy, later, "sent"),
        (Queued, None, Idle, later, "sent"),
        (Running, None, Busy, later, "working"),
        (Running, None, Idle, now, "working"),
        (Running, None, Unknown, later, "working"),
        (Running, None, Waiting, later, "waiting"),
        // Escape before the first word leaves no record.
        (Running, None, Idle, later, "interrupted"),
        // Background work called the agent again, and then nothing came.
        (Running, said(), Idle, later, "done"),
        (Running, said(), Busy, later, "working, with words"),
        (Resting, said(), Idle, later, "working, with words"),
        (Resting, said(), Waiting, now, "waiting"),
        (Ended, said(), Idle, now, "done"),
        (Ended, said(), Unknown, now, "done"),
        // Work that the transcript does not name keeps the client busy.
        (Ended, said(), Busy, later, "working, with words"),
        (Ended, None, Idle, now, "no_answer"),
        (Closed, said(), Busy, now, "done"),
        (Closed, None, Idle, now, "no_answer"),
        (Stopped, said(), Idle, now, "interrupted"),
        (Failed, None, Idle, now, "api"),
        (Faltered, None, Idle, later, "api"),
        (Faltered, None, Idle, now, "working"),
        (Faltered, None, Busy, later, "working"),
        (Faltered, None, Unknown, later, "working"),
    ] {
        let line = format!("{phase:?} {activity:?} {words:?} {quiet:?}");
        let course = Course {
            task: TaskId::from_number(1),
            phase,
            words,
            mixed: false,
        };
        assert_eq!(
            code(&followed(&course, activity, quiet)),
            expected,
            "{line}"
        );
    }
}

/// Nothing can try again in a session that is gone.
#[test]
fn a_session_that_ended_with_an_error_failed() {
    let course = |phase| {
        Some(Course {
            task: TaskId::from_number(1),
            phase,
            words: None,
            mixed: false,
        })
    };
    for (phase, expected) in [(Phase::Faltered, "api"), (Phase::Running, "closed")] {
        assert_eq!(code(&closed(&State::Sent, course(phase))), expected);
    }
}

#[test]
fn a_message_that_never_shows_up_is_uncertain() {
    let state = |state: State, activity, age| code(&not_seen(&state, activity, age));
    let before = ARRIVAL - Duration::from_secs(1);
    assert_eq!(state(State::Sent, Activity::Idle, before), "sent");
    assert_eq!(state(State::Sent, Activity::Idle, ARRIVAL), "unconfirmed");
    // A client that works keeps a message until its turn can take it.
    assert_eq!(state(State::Sent, Activity::Busy, ARRIVAL), "sent");
    // The server can lose its place in a transcript. The message was there.
    let working = State::Working(None);
    assert_eq!(state(working, Activity::Idle, ARRIVAL), "working");
}

fn sent() -> Task {
    let now = Instant::now();
    let party = |session: &str| Party {
        host: "Local".into(),
        session: session.into(),
        title: "Fix login".into(),
        agent: "Robot".into(),
        rights: Rights::Full,
    };
    Task {
        id: TaskId::from_number(1),
        from: party("a1"),
        to: party("s1"),
        step: 1,
        text: "Which port?".into(),
        state: State::Sent,
        mixed: false,
        made: now,
        changed: now,
    }
}
fn text() -> String {
    let envelope = crate::l1_entities::envelope::Envelope {
        task: TaskId::from_number(1),
        step: 1,
        title: "Plan".into(),
        agent: "Robot".into(),
        host: "Local".into(),
    };
    envelope.seal("Which port?")
}
fn read(console: &Console, transcripts: &Transcripts, tasks: &Tasks<()>) -> Result<Task, Failure> {
    run(read_task(
        console,
        transcripts,
        tasks,
        TO,
        &TaskId::from_number(1),
    ))
}
fn known() -> Tasks<()> {
    let tasks = Tasks::default();
    tasks.add(&sent(), "r1").unwrap();
    tasks
}

#[test]
fn a_task_follows_the_turn_to_its_end() {
    let (console, transcripts, tasks) = (Console::default(), Transcripts::default(), known());
    let state = || read(&console, &transcripts, &tasks).unwrap().state;
    let turns = || transcripts.turns.lock().unwrap();
    assert_eq!(state(), State::Sent);
    turns().message(&text(), false);
    assert_eq!(state(), State::Working(None));
    turns().ended("Port 80.");
    let done = State::Done(words("Port 80.").unwrap());
    assert_eq!(state(), done);
    // The answer needs no session any more.
    let gone = Console {
        gone: vec!["s1"],
        ..Console::default()
    };
    assert_eq!(read(&gone, &transcripts, &tasks).unwrap().state, done);
    assert!(gone.steps().is_empty());
}

/// The list can say "free" for a moment while the client begins its next step.
#[test]
fn only_a_fresh_look_ends_a_task() {
    let console = Console {
        activity_now: Some(Activity::Busy),
        ..Console::default()
    };
    let (transcripts, tasks) = (Transcripts::default(), known());
    transcripts.turns.lock().unwrap().message(&text(), false);
    let task = read(&console, &transcripts, &tasks).unwrap();
    assert_eq!(task.state, State::Working(None));
    assert_eq!(console.steps(), ["find"]);
    transcripts.turns.lock().unwrap().ended("Port 80.");
    let task = read(&console, &transcripts, &tasks).unwrap();
    assert_eq!(task.state, State::Working(words("Port 80.")));
    assert_eq!(console.steps(), ["find", "find", "find now"]);
}

#[test]
fn a_machine_that_does_not_answer_changes_nothing() {
    let offline = Console {
        offline: true,
        ..Console::default()
    };
    let (transcripts, tasks) = (Transcripts::default(), known());
    transcripts.turns.lock().unwrap().message(&text(), false);
    let task = read(&offline, &transcripts, &tasks).unwrap();
    assert_eq!(task.state, State::Sent);
}

#[test]
fn a_session_that_is_gone_says_nothing_more() {
    let gone = || Console {
        gone: vec!["s1"],
        ..Console::default()
    };
    let transcripts = Transcripts::default();
    let task = read(&gone(), &transcripts, &known()).unwrap();
    assert_eq!(code(&task.state), "closed");
    // Nobody can release a message to a session that no list shows.
    let tasks = Tasks::<()>::default();
    let held = Task {
        state: State::Held("reason"),
        ..sent()
    };
    tasks.add(&held, "r1").unwrap();
    let state = |console| read(&console, &transcripts, &tasks).unwrap().state;
    assert_eq!(state(Console::default()), held.state);
    assert_eq!(code(&state(gone())), "closed");
    let tasks = known();
    let said = State::Working(words("The tests run."));
    let id = TaskId::from_number(1);
    tasks.change(TO, &id, said, false).unwrap();
    let task = read(&gone(), &transcripts, &tasks).unwrap();
    assert_eq!(task.state, State::Done(words("The tests run.").unwrap()));
}

/// A person closes the session after its answer, and only then somebody asks for it.
#[test]
fn an_answer_outlives_its_session() {
    let after = |end: fn(&mut crate::l1_entities::turns::Turns)| {
        let (transcripts, tasks) = (Transcripts::default(), known());
        transcripts.turns.lock().unwrap().message(&text(), false);
        let task = read(&Console::default(), &transcripts, &tasks).unwrap();
        assert_eq!(task.state, State::Working(None));
        end(&mut transcripts.turns.lock().unwrap());
        let gone = Console {
            gone: vec!["s1"],
            ..Console::default()
        };
        read(&gone, &transcripts, &tasks).unwrap().state
    };
    let done = State::Done(words("Port 80.").unwrap());
    assert_eq!(after(|turns| turns.ended("Port 80.")), done);
    assert_eq!(code(&after(|turns| turns.stopped())), "interrupted");
    assert_eq!(code(&after(|turns| turns.failed())), "api");
    assert_eq!(code(&after(|_| ())), "closed");
}

/// Only a look that worked can say that a session is gone.
#[test]
fn a_look_that_fails_ends_no_task() {
    let (transcripts, tasks) = (Transcripts::default(), known());
    {
        let mut turns = transcripts.turns.lock().unwrap();
        turns.message(&text(), false);
        turns.ended("Port 80.");
    }
    for gone in [vec!["s1"], vec![]] {
        let blind = Console {
            gone,
            blind: true,
            ..Console::default()
        };
        let task = read(&blind, &transcripts, &tasks).unwrap();
        assert_eq!(task.state, State::Sent);
    }
    let task = read(&Console::default(), &transcripts, &tasks).unwrap();
    assert_eq!(code(&task.state), "done");
}

#[test]
fn a_task_that_nobody_knows_is_missing() {
    let error = read(
        &Console::default(),
        &Transcripts::default(),
        &Tasks::default(),
    )
    .unwrap_err();
    assert_eq!((error.kind, error.code), (Kind::Missing, "not_found"));
}

#[test]
fn an_answer_for_two_messages_says_so() {
    let (console, transcripts, tasks) = (Console::default(), Transcripts::default(), known());
    {
        let mut turns = transcripts.turns.lock().unwrap();
        turns.message(&text(), false);
        turns.message("A person helps", true);
        turns.ended("Both done.");
    }
    assert!(read(&console, &transcripts, &tasks).unwrap().mixed);
}
