use super::*;
use crate::l2_use_cases::stand_ins::{Console, THREADED, run, safety};

fn message<'a>(text: &'a str, request: &'a str) -> Message<'a, ()> {
    Message {
        session: "s1",
        text,
        host: Some("Local"),
        pane: Some("%1"),
        parts: vec![],
        request: Some(request),
    }
}
fn send(console: &Console, requests: &Requests, message: Message<'_, ()>) -> Result<(), Failure> {
    run(send_message(console, &safety(true), requests, message))
}

#[test]
fn a_message_is_checked_before_the_paste_and_before_the_enter() {
    let console = Console::default();
    send(&console, &Requests::default(), message("hi", "r1")).unwrap();
    assert_eq!(
        console.steps(),
        [
            "find",
            "lock",
            "status",
            "owner",
            "look",
            "write hi",
            "status",
            "owner",
            "look",
            "press Enter",
            "unlock"
        ]
    );
}

#[test]
fn a_dialog_that_opens_after_the_paste_gets_no_enter() {
    let console = Console {
        screens: vec!["ready", "Do you want to run it?"],
        ..Console::default()
    };
    let error = send(&console, &Requests::default(), message("hi", "r1")).unwrap_err();
    assert_eq!(
        (error.code, error.detail.as_str()),
        ("draft_only", "permission_prompt")
    );
    assert_eq!(console.writes(), ["write hi"]);
}

/// The Enter would choose from the menu, and the message would never arrive.
#[test]
fn an_open_menu_stops_the_paste_and_the_enter() {
    let before = Console {
        agent: Some(&THREADED),
        screens: vec!["menu"],
        ..Console::default()
    };
    let error = send(&before, &Requests::default(), message("hi", "r1")).unwrap_err();
    assert_eq!(
        (error.code, error.kind),
        ("permission_prompt", Kind::Conflict)
    );
    assert!(before.writes().is_empty());
    let after = Console {
        agent: Some(&THREADED),
        screens: vec!["ready", "menu"],
        ..Console::default()
    };
    let error = send(&after, &Requests::default(), message("hi", "r1")).unwrap_err();
    assert_eq!(
        (error.code, error.detail.as_str()),
        ("draft_only", "permission_prompt")
    );
    assert_eq!(after.writes(), ["write hi"]);
    // The owner can turn the check off.
    let (requests, hi) = (Requests::default(), message("hi", "r1"));
    run(send_message(&before, &safety(false), &requests, hi)).unwrap();
}

/// An escape could end the paste early, and the rest would arrive as keys.
#[test]
fn a_text_that_no_terminal_may_get_is_refused_at_once() {
    let long = "a".repeat(101);
    for (text, code) in [
        ("", "empty"),
        ("a\x1b[201~b", "message"),
        (long.as_str(), "too_large"),
    ] {
        let console = Console::default();
        let error = send(&console, &Requests::default(), message(text, "r1")).unwrap_err();
        assert_eq!(error.code, code);
        assert!(console.steps().is_empty());
    }
}

#[test]
fn a_target_that_is_not_the_one_on_the_page_gets_nothing() {
    let other_pane = Console {
        pane: "%2",
        ..Console::default()
    };
    let other_host = Console {
        host: "Other",
        ..Console::default()
    };
    let offline = Console {
        offline: true,
        ..Console::default()
    };
    let unknown = Console {
        agent: None,
        ..Console::default()
    };
    for (console, code) in [
        (other_pane, "stale"),
        (other_host, "stale"),
        (offline, "offline"),
        (unknown, "unknown_agent"),
    ] {
        let error = send(&console, &Requests::default(), message("hi", "r1")).unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(console.steps(), ["find"]);
    }
}

#[test]
fn a_pane_that_lost_its_agent_gets_nothing() {
    for refuse_on_prompt in [true, false] {
        let console = Console {
            broken: "owner",
            ..Console::default()
        };
        let error = run(send_message(
            &console,
            &safety(refuse_on_prompt),
            &Requests::default(),
            message("hi", "r1"),
        ))
        .unwrap_err();
        assert_eq!(error.code, "stale");
        assert!(console.writes().is_empty());
    }
}

/// The Enter would answer the prompt instead of sending the message.
#[test]
fn a_client_that_waits_for_a_choice_gets_nothing() {
    let dialog = Console {
        dialog: Ok(Some("permission prompt")),
        ..Console::default()
    };
    let silent = Console {
        dialog: Err("no answer"),
        ..Console::default()
    };
    let waiting = Console {
        agent: Some(&THREADED),
        needs_input: true,
        ..Console::default()
    };
    let prompt = Console {
        screens: vec!["Do you want to run it?"],
        ..Console::default()
    };
    for (console, code) in [
        (dialog, "permission_prompt"),
        (silent, "status_unavailable"),
        (waiting, "permission_prompt"),
        (prompt, "permission_prompt"),
    ] {
        let error = send(&console, &Requests::default(), message("hi", "r1")).unwrap_err();
        assert_eq!(error.code, code);
        assert!(console.writes().is_empty());
    }
}

/// The shell would run the message as a command, so this holds without the prompt check too.
#[test]
fn a_client_that_a_person_stopped_gets_nothing() {
    let console = Console {
        stopped: true,
        ..Console::default()
    };
    for refuse_on_prompt in [true, false] {
        let error = run(send_message(
            &console,
            &safety(refuse_on_prompt),
            &Requests::default(),
            message("hi", "r1"),
        ))
        .unwrap_err();
        assert_eq!(error.code, "permission_prompt");
        assert!(console.writes().is_empty());
    }
}

/// The owner can turn the prompt check off. The pane and the thread still count.
#[test]
fn without_the_prompt_check_the_pane_and_the_thread_are_still_checked() {
    let send = |console: &Console| {
        let requests = Requests::default();
        run(send_message(
            console,
            &safety(false),
            &requests,
            message("hi", "r1"),
        ))
    };
    let prompt = Console {
        screens: vec!["Do you want to run it?"],
        ..Console::default()
    };
    send(&prompt).unwrap();
    assert_eq!(
        prompt.steps(),
        [
            "find",
            "lock",
            "owner",
            "write hi",
            "owner",
            "press Enter",
            "unlock"
        ]
    );
    let other_thread = Console {
        agent: Some(&THREADED),
        confirmed: false,
        ..Console::default()
    };
    assert_eq!(send(&other_thread).unwrap_err().code, "thread_unknown");
    assert_eq!(other_thread.steps(), ["find", "lock", "thread", "unlock"]);
}

#[test]
fn a_repeat_gets_the_first_outcome_and_no_second_paste() {
    let (console, requests) = (Console::default(), Requests::default());
    send(&console, &requests, message("hi", "r1")).unwrap();
    send(&console, &requests, message("hi", "r1")).unwrap();
    assert_eq!(console.writes(), ["write hi", "press Enter"]);
    send(&console, &requests, message("hi", "r2")).unwrap();
    assert_eq!(console.writes().len(), 4);
}

#[test]
fn a_terminal_that_stops_answering_leaves_an_uncertain_send() {
    let console = Console {
        stuck: "write hi",
        ..Console::default()
    };
    let requests = Requests::default();
    for _ in 0..2 {
        let error = send(&console, &requests, message("hi", "r1")).unwrap_err();
        assert_eq!(error.code, "unconfirmed");
    }
    assert_eq!(console.writes(), ["write hi"]);
}

/// Nothing is in the draft yet, so the user may send the message again.
#[test]
fn a_terminal_that_never_answers_gets_nothing() {
    let console = Console {
        stuck: "look",
        ..Console::default()
    };
    let error = send(&console, &Requests::default(), message("hi", "r1")).unwrap_err();
    assert_eq!(error.code, "timeout");
    assert!(console.writes().is_empty());
}

/// A part of the message may be in the draft, or all of it may be on its way.
#[test]
fn a_fault_after_the_first_paste_leaves_an_uncertain_send() {
    let stuck = |step| Console {
        stuck: step,
        ..Console::default()
    };
    let broken = |step| Console {
        broken: step,
        ..Console::default()
    };
    for (console, code) in [
        // The terminal itself says whether a failed first paste may be there.
        (broken("paste notes\n"), "tmux"),
        (stuck("paste notes\n"), "unconfirmed"),
        (broken("paste look"), "unconfirmed"),
        (broken("press Enter"), "unconfirmed"),
    ] {
        let mut message = message("look", "r1");
        message.parts = vec![Part::Paste("notes".into())];
        let error = send(&console, &Requests::default(), message).unwrap_err();
        assert_eq!(error.code, code, "{:?}", console.writes());
    }
}

#[test]
fn an_upload_is_followed_by_one_more_check() {
    let console = Console::default();
    let mut message = message("look", "r1");
    message.parts = vec![Part::Image(()), Part::Paste("notes".into())];
    send(&console, &Requests::default(), message).unwrap();
    let steps = console.steps();
    let stored = steps.iter().position(|step| step == "store").unwrap();
    assert_eq!(steps[stored + 1..stored + 4], ["status", "owner", "look"]);
    assert_eq!(
        console.writes(),
        [
            "paste /image.png+",
            "paste notes\n",
            "paste look",
            "press Enter"
        ]
    );
}

#[test]
fn every_attached_text_ends_its_own_line() {
    let text = |words: &str| Part::Paste(words.into());
    let sent = |words, parts| {
        let console = Console::default();
        let mut message = message(words, "r1");
        message.parts = parts;
        send(&console, &Requests::default(), message).unwrap();
        console.writes()
    };
    let written = sent("look", vec![text("one"), text("two\n")]);
    let expected = ["paste one\n", "paste two\n", "paste look", "press Enter"];
    assert_eq!(written, expected);
    // An Enter follows the last part, and a new line before it would be sent too.
    let written = sent("", vec![text("one"), text("two")]);
    assert_eq!(written, ["paste one\n", "paste two", "press Enter"]);
    let written = sent("", vec![text("one"), Part::Image(())]);
    assert_eq!(written, ["paste one\n", "paste /image.png", "press Enter"]);
}

#[test]
fn a_text_that_the_agent_refuses_never_reaches_the_pane() {
    let (console, requests) = (Console::default(), Requests::default());
    let error = send(&console, &requests, message("/quit", "r1")).unwrap_err();
    assert_eq!(error.code, "terminal_command");
    let mut pasted = message("", "r2");
    pasted.parts = vec![Part::Paste("/quit".into())];
    let error = send(&console, &requests, pasted).unwrap_err();
    assert_eq!(error.code, "terminal_command");
    assert!(console.writes().is_empty());
}
