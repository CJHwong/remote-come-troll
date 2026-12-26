use super::*;
use rc_troll_core::l1_entities::{failure::Kind, rights::Rights, task::Party};
use std::time::{Duration, Instant};

fn task(state: Progress) -> Task {
    let party = |title: &str, session: &str, rights| Party {
        host: "Local".into(),
        session: session.into(),
        title: title.into(),
        agent: "codex".into(),
        rights,
    };
    let made = Instant::now();
    Task {
        id: TaskId::from_number(0x3f9a_1c20),
        from: party("Plan", "s-11", Rights::Limited("default".into())),
        to: party("Fix login", "s-22", Rights::Full),
        step: 2,
        text: "Which port?".into(),
        state,
        mixed: false,
        made,
        changed: made,
    }
}

#[test]
fn the_page_gets_only_held_messages_with_both_modes() {
    let held = task(Progress::Held("The receiver may do more."));
    let now = Moment {
        steady: held.made + Duration::from_secs(2),
        unix: 1_767_323_107_000,
    };
    assert_eq!(
        row(&held, now).unwrap(),
        json!({"task":"3f9a1c20","sender":{"title":"Plan","agent":"codex","host":"Local","session":"s-11"},
            "text":"Which port?","step":2,"senderMode":"default","receiverMode":"full access",
            "reason":"The receiver may do more.","time":1_767_323_105_000_i64})
    );
    assert!(row(&task(Progress::Sent), now).is_none());
}

#[test]
fn a_released_message_that_did_not_arrive_is_an_error_for_the_page() {
    let failure = Failure::new(Kind::Broken, "unconfirmed", "Look first.");
    assert_eq!(
        arrived(task(Progress::Failed(failure.clone()))),
        Err(failure)
    );
    assert_eq!(arrived(task(Progress::Sent)), Ok(()));
}

fn message(number: u32, host: &str, session: &str, rights: Rights) -> (TaskId, Party) {
    let to = Party {
        host: host.into(),
        session: session.into(),
        rights,
        ..task(Progress::Sent).to
    };
    (TaskId::from_number(number), to)
}

#[test]
fn a_row_names_its_held_messages_and_the_mode_that_counts_for_each() {
    let planning = Rights::Limited("plan".into());
    let held = [
        message(1, "Local", "s-22", planning),
        message(2, "lab", "s-22", Rights::Unknown),
        message(3, "Local", "s-22", Rights::Full),
        message(4, "Local", "gone", Rights::Full),
    ];
    let row = |host: &str, id: &str| json!({"host":host,"id":id});
    let mut rows = [
        row("Local", "s-22"),
        row("lab", "s-22"),
        row("Local", "s-11"),
    ];
    add(&held, &mut rows);
    let named = |task: &str, mode: &str| json!({"task":task,"receiverMode":mode});
    let here = json!([named("00000001", "plan"), named("00000003", "full access")]);
    let there = json!([named("00000002", "unknown")]);
    let found = rows.each_ref().map(|row| row.get("held").cloned());
    assert_eq!(found, [Some(here), Some(there), None]);
}

/// The phone sounds once for each new mark. A person reads the oldest message first, so the mark
/// of the newest one stays the same until the last one is gone.
#[test]
fn a_held_message_calls_the_phone_and_a_question_of_the_session_comes_first() {
    let row = |id: &str, kind: &str, mark: Value| json!({"host":"Local","id":id,"title":"Fix login","kind":kind,"detail":"","mark":mark});
    let asked = json!({"at":1000,"position":7});
    let rows = [
        row("quiet", "quiet", Value::Null),
        row("working", "working", Value::Null),
        row("finished", "finished", asked.clone()),
        row("asks", "needs", asked.clone()),
        row("other", "quiet", Value::Null),
    ];
    let held = [
        message(1, "Local", "quiet", Rights::Full),
        message(2, "Local", "quiet", Rights::Full),
        message(3, "Local", "working", Rights::Full),
        message(4, "Local", "finished", Rights::Full),
        message(5, "Local", "asks", Rights::Full),
        message(6, "lab", "other", Rights::Full),
    ];
    let mut called = rows.clone();
    ring(&held, &mut called);
    let call = |id: &str, task: &str| {
        let mut row = row(id, "needs", json!({"task":task}));
        row["detail"] = "message".into();
        row
    };
    assert_eq!(called[0], call("quiet", "00000002"));
    assert_eq!(called[1], call("working", "00000003"));
    assert_eq!(called[2], call("finished", "00000004"));
    assert_eq!(called[3..], rows[3..]);
    let mut later = rows.clone();
    ring(&held[1..], &mut later);
    assert_eq!(later[0], called[0], "the older message is gone");
    let mut none = rows.clone();
    ring(&[], &mut none);
    assert_eq!(none, rows);
}
