use super::*;
use crate::l2_use_cases::stand_ins::{ASK, Console, THREADED, question, run};

fn asking() -> Console {
    Console {
        screens: vec![ASK],
        ..Console::default()
    }
}
fn reply(question: &str, answer: Answer) -> Reply<'_> {
    Reply {
        session: "s1",
        question,
        request: "r1",
        host: "Local",
        pane: "%1",
        answers: vec![answer],
    }
}
fn pick(place: usize) -> Answer {
    Answer {
        picked: vec![place],
        other: String::new(),
    }
}
fn own(text: &str) -> Answer {
    Answer {
        picked: vec![],
        other: text.into(),
    }
}
fn answer(console: &Console, reply: Reply<'_>) -> Result<(), Failure> {
    run(answer_question(
        console,
        console,
        &Requests::default(),
        reply,
    ))
}

#[test]
fn a_choice_is_one_digit_after_the_question_is_seen() {
    let console = asking();
    answer(&console, reply("q1", pick(1))).unwrap();
    assert_eq!(
        console.steps(),
        [
            "find", "lock", "owner", "find", "look", "look", "press 2", "unlock"
        ]
    );
}

#[test]
fn a_question_that_changed_or_moved_gets_no_key() {
    let console = asking();
    let error = answer(&console, reply("q0", pick(1))).unwrap_err();
    assert_eq!(error.code, "question_changed");
    let error = answer(&console, reply("q1", pick(7))).unwrap_err();
    assert_eq!(error.code, "answers");
    assert!(console.writes().is_empty());

    let elsewhere = Console::default();
    let error = answer(&elsewhere, reply("q1", pick(1))).unwrap_err();
    assert_eq!(error.code, "question_moved");
    assert!(elsewhere.writes().is_empty());

    let other_pane = Console {
        pane: "%2",
        ..asking()
    };
    let other_host = Console {
        host: "Other",
        ..asking()
    };
    for moved in [other_pane, other_host] {
        let error = answer(&moved, reply("q1", pick(1))).unwrap_err();
        assert_eq!(error.code, "stale");
        assert_eq!(moved.steps(), ["find"]);
    }
}

#[test]
fn a_pane_that_lost_its_agent_gets_no_key() {
    let console = Console {
        broken: "owner",
        ..asking()
    };
    let error = answer(&console, reply("q1", pick(1))).unwrap_err();
    assert_eq!(error.code, "stale");
    assert!(console.writes().is_empty());
}

/// A client that takes a note would send its last row on a digit, before the note is there.
#[test]
fn an_own_answer_is_typed_in_its_row_or_pasted_as_a_note() {
    let row = Console {
        screens: vec![ASK, "Which one?\n> 3. ", "Which one?\n> 3. Green"],
        ..Console::default()
    };
    answer(&row, reply("q1", own("Green"))).unwrap();
    assert_eq!(row.writes(), ["press 3", "type Green", "press Enter"]);

    let last = "Which one?\n  1. Red\n  2. Blue\n> 3. Other";
    let note = Console {
        agent: Some(&THREADED),
        screens: vec![
            ASK,
            "Which one?\n  1. Red\n> 2. Blue\n  3. Other",
            last,
            last,
            "Which one?\n> 3. Other\nGreen",
        ],
        ..Console::default()
    };
    answer(&note, reply("q1", own("Green"))).unwrap();
    assert_eq!(
        note.writes(),
        [
            "press Down",
            "press Down",
            "press Tab",
            "paste Green",
            "press Enter"
        ]
    );
}

/// Someone at the terminal may have ticked a choice already.
#[test]
fn only_a_choice_with_the_wrong_tick_gets_its_digit() {
    let first = "Which ones?\n> 1. [x] Red\n  2. [x] Blue\n  3. [ ] Green\n  4. [ ] Other";
    let console = |screens| Console {
        questions: vec![question("Which ones?", true, &["Red", "Blue", "Green"])],
        screens,
        ..Console::default()
    };
    let red_and_green = || Answer {
        picked: vec![0, 2],
        other: String::new(),
    };
    let ready = console(vec![
        first,
        "Which ones?\n> 1. [x] Red\n  2. [ ] Blue\n  3. [ ] Green\n  4. [ ] Other",
        "Which ones?\n> 1. [x] Red\n  2. [ ] Blue\n  3. [x] Green\n  4. [ ] Other",
        "Which ones?\n  1. [x] Red\n  2. [ ] Blue\n  3. [x] Green\n  4. [ ] Other\n> Next",
    ]);
    answer(&ready, reply("q1", red_and_green())).unwrap();
    assert_eq!(
        ready.writes(),
        ["press 2", "press 3", "press Tab", "press Enter"]
    );

    let deaf = console(vec![first]);
    let error = answer(&deaf, reply("q1", red_and_green())).unwrap_err();
    assert_eq!(error.code, "unconfirmed");
    assert_eq!(deaf.writes(), ["press 2", "press 3"]);
}

/// The last digit sends the whole set.
#[test]
fn a_set_ends_only_on_a_page_with_the_same_answers() {
    let keys = ["press 2", "press 3", "type Nine", "press Enter", "press 1"];
    for (page, sent) in [
        ("Blue, Nine\n> 1. Send\n  2. Cancel", true),
        ("Red, Nine\n> 1. Send\n  2. Cancel", false),
        ("Blue, Ten\n> 1. Send\n  2. Cancel", false),
    ] {
        let console = Console {
            questions: vec![
                question("Which one?", false, &["Red", "Blue"]),
                question("How many?", false, &["One", "Two"]),
            ],
            screens: vec![
                ASK,
                "How many?\n> 1. One\n  2. Two\n  3. Other",
                "How many?\n  1. One\n  2. Two\n> 3. ",
                "How many?\n  1. One\n  2. Two\n> 3. Nine",
                page,
            ],
            ..Console::default()
        };
        let reply = Reply {
            answers: vec![pick(1), own("Nine")],
            ..reply("q1", pick(1))
        };
        assert_eq!(answer(&console, reply).is_ok(), sent, "{page}");
        let pressed = keys.len() - usize::from(!sent);
        assert_eq!(console.writes(), keys[..pressed], "{page}");
    }
}

/// A line break would send the answer early, and an escape could press other keys.
#[test]
fn an_own_answer_is_one_short_line() {
    let long = "a".repeat(2_001);
    for text in ["a\nb", "a\x1b[201~b", long.as_str()] {
        let console = asking();
        let error = answer(&console, reply("q1", own(text))).unwrap_err();
        assert_eq!(error.code, "answers");
        assert!(console.steps().is_empty());
    }
}

#[test]
fn a_repeat_gets_the_first_outcome_and_no_second_key() {
    let (console, requests) = (asking(), Requests::default());
    for _ in 0..2 {
        let reply = reply("q1", pick(1));
        run(answer_question(&console, &console, &requests, reply)).unwrap();
    }
    assert_eq!(console.writes(), ["press 2"]);
}

#[test]
fn an_answer_that_the_agent_does_not_record_is_uncertain() {
    let console = Console {
        records: false,
        ..asking()
    };
    let error = answer(&console, reply("q1", pick(0))).unwrap_err();
    assert_eq!(error.code, "unconfirmed");
    assert_eq!(console.writes(), ["press 1"]);
}

/// The same fault is a plain error before the first key and an uncertain answer after it.
#[test]
fn a_terminal_that_fails_after_the_first_key_leaves_an_uncertain_answer() {
    let before = Console {
        screens: vec!["gone"],
        ..Console::default()
    };
    let error = answer(&before, reply("q1", own("Green"))).unwrap_err();
    assert_eq!(error.code, "tmux");
    assert!(before.writes().is_empty());

    let after = Console {
        screens: vec![ASK, ASK, "gone"],
        ..Console::default()
    };
    let error = answer(&after, reply("q1", own("Green"))).unwrap_err();
    assert_eq!(
        (error.code, error.detail.as_str()),
        ("unconfirmed", "the pane is gone")
    );
    assert_eq!(after.writes(), ["press 3", "type Green"]);
}

/// The same holds for a terminal that stops answering, and for a key that fails.
#[test]
fn a_key_without_a_result_leaves_an_uncertain_answer() {
    let silent = Console {
        stuck: "look",
        ..asking()
    };
    let error = answer(&silent, reply("q1", pick(1))).unwrap_err();
    assert_eq!(error.code, "timeout");
    assert!(silent.writes().is_empty());

    let stuck = Console {
        stuck: "press 2",
        ..asking()
    };
    let broken = Console {
        broken: "press 2",
        ..asking()
    };
    for console in [stuck, broken] {
        let error = answer(&console, reply("q1", pick(1))).unwrap_err();
        assert_eq!(error.code, "unconfirmed");
        assert_eq!(console.writes(), ["press 2"]);
    }
}

#[test]
fn an_unknown_agent_gets_no_key() {
    let console = Console {
        agent: None,
        ..asking()
    };
    let error = answer(&console, reply("q1", pick(0))).unwrap_err();
    assert_eq!(error.code, "unknown_agent");
    assert!(console.writes().is_empty());
}
