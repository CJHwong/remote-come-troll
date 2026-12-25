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

#[test]
fn only_a_row_with_held_messages_gets_their_number() {
    let place = |host: &str, id: &str| (host.to_owned(), id.to_owned());
    let held = [
        place("Local", "s-22"),
        place("lab", "s-22"),
        place("Local", "s-22"),
        place("Local", "gone"),
    ];
    let row = |host: &str, id: &str| json!({"host":host,"id":id});
    let mut rows = [
        row("Local", "s-22"),
        row("lab", "s-22"),
        row("Local", "s-11"),
    ];
    mark(&held, &mut rows);
    let numbers = rows.each_ref().map(|row| row.get("held").cloned());
    assert_eq!(numbers, [Some(json!(2)), Some(json!(1)), None]);
}
