use super::*;
use crate::l1_entities::{rights::Rights, task::Party, turns::Reply};

const TO: Address<'static> = Address {
    host: "Local",
    session: "s1",
};

fn party(session: &str) -> Party {
    Party {
        host: "Local".into(),
        session: session.into(),
        title: "Fix login".into(),
        agent: "Robot".into(),
        rights: Rights::Full,
    }
}
fn task(number: u32, to: &str, state: State) -> Task {
    let now = Instant::now();
    Task {
        id: TaskId::from_number(number),
        from: party("a1"),
        to: party(to),
        step: 1,
        text: "Which port?".into(),
        state,
        mixed: false,
        made: now,
        changed: now,
    }
}
fn words(text: &str) -> Reply {
    Reply {
        text: text.into(),
        truncated: false,
    }
}
fn state_after(state: State, minutes: u64) -> Option<State> {
    let tasks = Tasks::<()>::default();
    tasks.add(&task(1, "s1", state), "r1").unwrap();
    let later = Instant::now() + Duration::from_secs(minutes * 60);
    let entries = tasks.entries_at(later);
    entries.first().map(|entry| entry.task.state.clone())
}

#[test]
fn a_message_that_nobody_answers_ends_by_itself() {
    let reason = State::Held("reason");
    assert_eq!(state_after(reason.clone(), 29), Some(reason.clone()));
    let Some(State::Rejected(failure)) = state_after(reason, 31) else {
        panic!("a held message must not wait for ever");
    };
    assert_eq!(failure.code, "hold_expired");
    for open in [State::Sent, State::Working(None), State::Waiting(None)] {
        assert_eq!(state_after(open.clone(), 119), Some(open.clone()));
        let Some(State::Failed(failure)) = state_after(open, 121) else {
            panic!("an open message must not stay for ever");
        };
        assert_eq!(failure.code, "expired");
    }
    // A development server in the background never ends. The words before it count.
    let said = State::Working(Some(words("Port 80.")));
    assert_eq!(state_after(said, 121), Some(State::Done(words("Port 80."))));
}

#[test]
fn an_answer_stays_for_an_hour_after_its_end() {
    let tasks = Tasks::<()>::default();
    tasks.add(&task(1, "s1", State::Sent), "r1").unwrap();
    let done = State::Done(words("Port 80."));
    let id = TaskId::from_number(1);
    tasks.change(TO, &id, done.clone(), true).unwrap();
    // The last word stands, whatever somebody reads later.
    let late = tasks.change(TO, &id, State::Working(None), false).unwrap();
    assert_eq!((late.state, late.mixed), (done, true));
    let after = |minutes: u64| Instant::now() + Duration::from_secs(minutes * 60);
    assert_eq!(tasks.entries_at(after(59)).len(), 1);
    assert_eq!(tasks.entries_at(after(61)).len(), 0);
    assert!(tasks.find("Local", "s1", &id).is_none());
}

#[test]
fn a_receiver_that_owes_an_answer_gets_no_second_message() {
    let tasks = Tasks::<()>::default();
    tasks.add(&task(1, "s1", State::Sent), "r1").unwrap();
    let error = tasks
        .add(&task(2, "s1", State::Sent), "r2")
        .expect_err("two messages would share one answer");
    assert_eq!(error.code, "busy");
    tasks.add(&task(3, "s2", State::Sent), "r3").unwrap();
    // A held message is not in the pane, so it waits beside the open one.
    let held = task(4, "s1", State::Held("reason"));
    tasks.add(&held, "r4").unwrap();
    assert_eq!(tasks.claim(TO, &held.id).unwrap_err().code, "busy");
    // The receiver said something and only its background work goes on.
    let said = State::Working(Some(words("The tests run.")));
    tasks
        .change(TO, &TaskId::from_number(1), said, false)
        .unwrap();
    assert_eq!(tasks.claim(TO, &held.id).unwrap().state, State::Sent);
    assert_eq!(tasks.claim(TO, &held.id).unwrap_err().code, "busy");
}

/// Somebody can begin to read a held message, and end after the user let it go.
#[test]
fn only_a_release_that_failed_holds_a_message_again() {
    let tasks = Tasks::<()>::default();
    let held = task(1, "s1", State::Held("reason"));
    tasks.add(&held, "r1").unwrap();
    tasks.claim(TO, &held.id).unwrap();
    let read = tasks.change(TO, &held.id, held.state.clone(), false);
    assert_eq!(read.unwrap().state, State::Sent);
    tasks.put_back(&held);
    assert_eq!(tasks.claim(TO, &held.id).unwrap().state, State::Sent);
    // An answer is there, so the text did arrive.
    let done = State::Done(words("Port 80."));
    tasks.change(TO, &held.id, done, false).unwrap();
    tasks.put_back(&held);
    assert!(tasks.held().is_empty());
}

#[test]
fn a_task_belongs_to_one_receiver() {
    let tasks = Tasks::<()>::default();
    let held = task(1, "s1", State::Held("reason"));
    tasks.add(&held, "r1").unwrap();
    tasks.add(&task(2, "s1", State::Sent), "r2").unwrap();
    let numbers = |session: &str| -> Vec<String> {
        let own = tasks.of("Local", session);
        own.iter().map(|task| task.id.as_str().into()).collect()
    };
    assert_eq!(numbers("s1"), ["00000002", "00000001"]);
    assert!(numbers("s2").is_empty() && tasks.of("Other", "s1").is_empty());
    assert_eq!(tasks.held(), [(held.id.clone(), held.to.clone())]);
    let other = Address {
        session: "s2",
        ..TO
    };
    assert_eq!(tasks.claim(other, &held.id).unwrap_err().code, "not_found");
    assert_eq!(
        tasks.drop_held(other, &held.id).unwrap_err().code,
        "not_found"
    );
    let dropped = tasks.drop_held(TO, &held.id).unwrap();
    assert!(matches!(dropped.state, State::Rejected(failure) if failure.code == "hold_dropped"));
    assert_eq!(tasks.drop_held(TO, &held.id).unwrap_err().code, "not_held");
    assert_eq!(tasks.claim(TO, &held.id).unwrap_err().code, "busy");
    assert!(tasks.held().is_empty());
}

#[test]
fn a_full_memory_forgets_an_ended_message_and_never_an_open_one() {
    let tasks = Tasks::<()>::default();
    for number in 0..CAPACITY as u32 {
        let open = task(number, &format!("s{number}"), State::Sent);
        tasks.add(&open, "r").unwrap();
    }
    let next = task(100, "new", State::Sent);
    let error = tasks.add(&next, "r").unwrap_err();
    assert_eq!((error.code, error.kind), ("full", Kind::Full));
    let ended = TaskId::from_number(7);
    let to = Address {
        host: "Local",
        session: "s7",
    };
    tasks
        .change(to, &ended, State::Done(words("Yes.")), false)
        .unwrap();
    tasks.add(&next, "r").unwrap();
    assert!(tasks.find("Local", "s7", &ended).is_none());
    assert_eq!(tasks.entries().len(), CAPACITY);
}

/// Every list that was saved, the newest last.
#[derive(Clone, Default)]
struct Paper(Arc<Mutex<Vec<Vec<OpenTask>>>>);
impl TaskGateway for Paper {
    fn save(&self, open: &[OpenTask]) {
        self.0.lock().unwrap().push(open.to_vec());
    }
}
impl Paper {
    fn states(&self) -> Vec<Vec<State>> {
        let lists = self.0.lock().unwrap();
        let state = |open: &OpenTask| open.task.state.clone();
        let states = lists.iter().map(|list| list.iter().map(state).collect());
        states.collect()
    }
}
fn receiver() -> Arc<Session<()>> {
    Arc::new(Session {
        id: "s1".into(),
        title: String::new(),
        folder: String::new(),
        activity: crate::l2_use_cases::boundaries::Activity::Idle,
        host: "Local".into(),
        pane: "%1".into(),
        offline: false,
        needs_input: false,
        agent: None,
        row: (),
    })
}

#[test]
fn each_change_of_an_open_message_is_saved_once() {
    let paper = Paper::default();
    let tasks = Tasks::restored(Box::new(paper.clone()), Vec::new());
    let until = State::Queued(Instant::now() + Duration::from_secs(60));
    let queued = task(1, "s1", until.clone());
    tasks.add(&queued, "r1").unwrap();
    tasks.saw(TO, &queued.id, &receiver());
    tasks.saw(TO, &queued.id, &receiver());
    tasks
        .claim_queued(&queued, party("s1"), State::Sent)
        .unwrap();
    // The words stay in the transcript, and a reader looks again and again.
    for said in ["Let me", "Let me look."] {
        let working = State::Working(Some(words(said)));
        tasks.change(TO, &queued.id, working, true).unwrap();
    }
    assert_eq!(paper.states(), [vec![until], vec![State::Sent]]);
    tasks
        .change(TO, &queued.id, State::Done(words("Port 80.")), false)
        .unwrap();
    assert_eq!(paper.states().last(), Some(&vec![]));
}

#[test]
fn a_message_that_ends_by_itself_is_saved_no_longer() {
    let paper = Paper::default();
    let tasks = Tasks::restored(Box::new(paper.clone()), Vec::new());
    let held = task(1, "s1", State::Held("reason"));
    tasks.add(&held, "r1").unwrap();
    tasks.saw(TO, &held.id, &receiver());
    drop(tasks.entries_at(Instant::now() + Duration::from_secs(31 * 60)));
    assert_eq!(paper.states(), [vec![held.state], vec![]]);
}

#[test]
fn a_new_server_goes_on_with_the_open_messages() {
    let paper = Paper::default();
    let before = Tasks::restored(Box::new(paper.clone()), Vec::new());
    let until = Instant::now() + Duration::from_secs(60);
    for (number, state) in [
        (1, State::Sent),
        (2, State::Queued(until)),
        (3, State::Queued(until)),
        (4, State::Held("reason")),
    ] {
        let task = task(number, "s1", state);
        before.add(&task, &format!("r{number}")).unwrap();
        before.saw(TO, &task.id, &receiver());
    }
    let id = TaskId::from_number;
    before.cancel(TO, &id(3), "a1").unwrap();
    let left = paper.0.lock().unwrap().last().unwrap().clone();

    let after = Tasks::<()>::restored(Box::new(Paper::default()), left);
    let queued = after.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, id(2));
    assert_eq!(after.pane(TO, &id(2)).as_deref(), Some("%1"));
    assert_eq!(after.held().len(), 1);
    assert!(after.find("Local", "s1", &id(3)).is_none());
    // A repeat gets the first message, and the open answer still blocks the queue.
    let repeated = after.repeated(party("a1").address(), TO, "r2").unwrap();
    assert_eq!(repeated.id, id(2));
    let early = after.claim_queued(&queued[0], party("s1"), State::Sent);
    assert_eq!(early.unwrap_err().code, "busy");
}
