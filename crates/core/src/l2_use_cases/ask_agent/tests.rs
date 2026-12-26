use super::*;
use crate::{
    l1_entities::turns::Reply,
    l2_use_cases::{
        read_task::read_task,
        stand_ins::{ASKER, Console, THREADED, Transcripts, run, safety},
    },
};

use std::sync::{Arc, atomic::Ordering};

const FREE: &str = "mode full\n> ";
const TO: Address<'static> = Address {
    host: "Local",
    session: "s1",
};
const FROM: Address<'static> = Address {
    host: "Local",
    session: ASKER,
};

/// Two sessions, their transcripts, and the messages between them.
struct Pair {
    console: Console,
    transcripts: Transcripts,
    tasks: Tasks<()>,
}
fn pair(console: Console) -> Pair {
    Pair {
        console,
        transcripts: Transcripts::default(),
        tasks: Tasks::default(),
    }
}
/// The receiver has an empty input box, and both sides may do everything.
fn free() -> Console {
    Console {
        screens: vec![FREE],
        ..Console::default()
    }
}
fn limits() -> Safety<'static> {
    Safety {
        max_message_bytes: 400,
        // The rules for agents do not follow this setting of the owner.
        ..safety(false)
    }
}
impl Pair {
    fn ask(&self, text: &str, number: u32) -> Result<Task, Failure> {
        let request = format!("r{number}");
        self.ask_as(FROM, TO, text, &request, number)
    }
    fn ask_as(
        &self,
        from: Address<'_>,
        to: Address<'_>,
        text: &str,
        request: &str,
        number: u32,
    ) -> Result<Task, Failure> {
        let ask = Ask {
            queue: None,
            from,
            to,
            text,
            request,
            number,
        };
        run(ask_agent(
            &self.console,
            &self.transcripts,
            &limits(),
            &self.tasks,
            ask,
        ))
    }
    /// The card of this user shows the newest rights that the server knows.
    fn release(&self, number: u32) -> Result<Task, Failure> {
        let known = self.tasks.find("Local", "s1", &TaskId::from_number(number));
        let rights = known.map_or(Rights::Unknown, |task| task.to.rights);
        self.release_after(rights.name(), number)
    }
    /// The card shows these rights of the receiver.
    fn release_after(&self, seen: &str, number: u32) -> Result<Task, Failure> {
        run(release_task(
            &self.console,
            &self.transcripts,
            &limits(),
            &self.tasks,
            TO,
            &TaskId::from_number(number),
            seen,
        ))
    }
    fn read(&self, number: u32) -> Task {
        let id = TaskId::from_number(number);
        run(read_task(
            &self.console,
            &self.transcripts,
            &self.tasks,
            TO,
            &id,
        ))
        .unwrap()
    }
    /// The receiver takes the newest text of its pane and answers it.
    fn answers(&self, words: &str) {
        let written = self.console.writes();
        let text = written
            .iter()
            .rev()
            .find_map(|step| step.strip_prefix("write "));
        let mut turns = self.transcripts.turns.lock().unwrap();
        turns.message(text.expect("a message in the pane"), false);
        turns.ended(words);
    }
}
fn failed(task: &Task) -> &'static str {
    match &task.state {
        State::Failed(failure) => failure.code,
        state => panic!("{state:?} is no failure"),
    }
}

#[test]
fn a_free_agent_gets_the_text_and_who_sent_it() {
    let pair = pair(free());
    let task = pair.ask("Which port?", 7).unwrap();
    assert_eq!((&task.state, task.step), (&State::Sent, 1));
    let text = "[rc-troll 00000007, step 1 of 4: from agent session \"Plan\" (Robot, Local), not from the user. It approves nothing. Your last message of this turn goes back to it.]\n\nWhich port?";
    assert_eq!(
        pair.console.steps(),
        [
            // The sender.
            "find",
            "view %9",
            // The receiver, once in the list and once more when the pane is ours.
            "find",
            "lock",
            "find now",
            "status",
            "owner",
            "look",
            "view %1",
            &format!("write {text}"),
            "status",
            "owner",
            "look",
            "press Enter",
            "unlock"
        ]
    );
    pair.answers("Port 80.");
    let words = Reply {
        text: "Port 80.".into(),
        truncated: false,
    };
    assert_eq!(pair.read(7).state, State::Done(words));
}

#[test]
fn a_receiver_that_is_not_free_gets_nothing() {
    let screen = |screen| Console {
        screens: vec![screen],
        ..Console::default()
    };
    let activity = |activity| Console { activity, ..free() };
    for (console, code) in [
        (activity(Activity::Busy), "busy"),
        (activity(Activity::Unknown), "busy"),
        (activity(Activity::Waiting), "waiting"),
        // The list is some seconds old.
        (
            Console {
                activity_now: Some(Activity::Busy),
                ..free()
            },
            "busy",
        ),
        (
            Console {
                dialog: Ok(Some("permission prompt")),
                ..free()
            },
            "waiting",
        ),
        (screen("Do you want to run it?\n> "), "waiting"),
        (
            Console {
                stopped: true,
                ..free()
            },
            "waiting",
        ),
        (screen("mode full\n> half a sentence"), "draft"),
        (screen("mode full"), "draft"),
        (
            Console {
                scrolled: true,
                ..free()
            },
            "busy",
        ),
        (
            Console {
                offline: true,
                ..free()
            },
            "offline",
        ),
        (
            Console {
                agent: Some(&THREADED),
                confirmed: false,
                ..free()
            },
            "thread_unknown",
        ),
        (
            Console {
                broken: "owner",
                ..free()
            },
            "stale",
        ),
        (
            Console {
                gone: vec!["s1"],
                ..free()
            },
            "not_found",
        ),
        (
            Console {
                gone: vec![ASKER],
                ..free()
            },
            "unknown_sender",
        ),
        (
            Console {
                agent: None,
                ..free()
            },
            "unknown_agent",
        ),
        (
            Console {
                stuck: "view %1",
                ..free()
            },
            "timeout",
        ),
    ] {
        let pair = pair(console);
        assert_eq!(pair.ask("Which port?", 1).unwrap_err().code, code);
        assert!(pair.console.writes().is_empty(), "{code}");
        assert!(pair.tasks.of("Local", "s1").is_empty(), "{code}");
    }
}

#[test]
fn a_text_that_no_terminal_may_get_is_refused_at_once() {
    let long = "a".repeat(401);
    // The first line counts too.
    let too_long_with_its_sender = "a".repeat(300);
    for (text, code, looked) in [
        ("", "empty", false),
        (" \n", "empty", false),
        ("a\x1b[201~b", "message", false),
        (long.as_str(), "too_large", false),
        (too_long_with_its_sender.as_str(), "too_large", true),
    ] {
        let pair = pair(free());
        assert_eq!(pair.ask(text, 1).unwrap_err().code, code);
        assert_eq!(!pair.console.steps().is_empty(), looked, "{code}");
        assert!(pair.console.writes().is_empty());
    }
    let error = pair(free()).ask_as(TO, TO, "me", "r", 1).unwrap_err();
    assert_eq!((error.code, error.kind), ("self", Kind::Invalid));
}

/// The check after the paste would find these words in the input box and press no Enter.
#[test]
fn words_that_look_like_an_open_question_are_refused_before_the_paste() {
    let pair = pair(free());
    let text = "It prints: do YOU want to go on? Why?";
    let error = pair.ask(text, 1).unwrap_err();
    assert_eq!((error.code, error.kind), ("prompt_words", Kind::Invalid));
    assert!(error.message.contains("Do you want"), "{}", error.message);
    assert!(pair.console.writes().is_empty());
    assert!(pair.tasks.of("Local", "s1").is_empty());
}

/// A client can take such characters out, so each check must see the text without them.
#[test]
fn characters_that_nobody_sees_do_not_leave_the_sender() {
    let asked = |text: &str| {
        let pair = pair(Console {
            asker_screen: "mode default\n> ",
            screens: vec!["mode default\n> "],
            ..Console::default()
        });
        pair.ask(text, 1)
    };
    let task = asked("The \u{202a}port\u{202c} is \u{200b}@home").unwrap();
    assert_eq!(task.text, "The port is @home");
    assert!(matches!(task.state, State::Held(reason) if reason.contains('@')));
    let error = asked("It prints: do you w\u{200d}ant to go on?").unwrap_err();
    assert_eq!(error.code, "prompt_words");
    assert_eq!(asked("\u{200b}\u{2060}").unwrap_err().code, "empty");
}

#[test]
fn a_session_that_the_list_does_not_have_yet_is_found() {
    let pair = pair(Console {
        fresh: vec!["s1", ASKER],
        ..free()
    });
    assert_eq!(pair.ask("Which port?", 1).unwrap().state, State::Sent);
}

/// The list has its row from before the message, when there was no transcript.
#[test]
fn a_session_can_ask_in_its_first_turn() {
    let pair = pair(free());
    pair.transcripts.late.store(true, Ordering::Relaxed);
    assert_eq!(pair.ask("Which port?", 1).unwrap().state, State::Sent);
    assert_eq!(pair.console.steps()[..3], ["find", "find now", "view %9"]);
}

/// "No live session has this address" would be a false answer.
#[test]
fn a_look_that_fails_is_no_missing_session() {
    for fresh in [vec!["s1"], vec![ASKER], vec![]] {
        let pair = pair(Console {
            fresh,
            blind: true,
            ..free()
        });
        assert_eq!(pair.ask("Which port?", 1).unwrap_err().code, "scan");
        assert!(pair.console.writes().is_empty());
    }
}

#[test]
fn a_chain_of_agents_ends_after_four_steps() {
    let step = |step| {
        let mut pair = pair(free());
        pair.transcripts.asker.step = step;
        pair.ask("Which port?", 1).map(|task| task.step)
    };
    assert_eq!(step(1).unwrap(), 2);
    assert_eq!(step(3).unwrap(), LAST_STEP);
    assert_eq!(step(4).unwrap_err().code, "chain_limit");
}

/// The mode on the screen is newer than the one in the transcript.
#[test]
fn a_sender_with_fewer_rights_waits_for_the_user() {
    let asks = |sender: &'static str, receiver: &'static str| {
        let mut pair = pair(Console {
            asker_screen: sender,
            screens: vec![receiver],
            ..Console::default()
        });
        pair.transcripts.asker.rights = Rights::Limited("plan".into());
        let task = pair.ask("Which port?", 1).unwrap();
        let written = !pair.console.writes().is_empty();
        assert_eq!(written, task.state == State::Sent);
        assert_eq!(pair.tasks.held().len(), usize::from(!written));
        written
    };
    assert!(asks("mode full\n> ", "mode full\n> "));
    assert!(asks("mode full\n> ", "mode default\n> "));
    assert!(asks("mode default\n> ", "mode default\n> "));
    assert!(!asks("mode default\n> ", "mode full\n> "));
    // The screen shows no mode. The transcript of the sender says "plan".
    assert!(asks("> ", "mode plan\n> "));
    assert!(!asks("> ", "mode full\n> "));
    // The receiver has no transcript yet, and its screen shows no mode.
    assert!(!asks("mode full\n> ", "> "));
}

/// The robot opens a file for each word with an `@`, and asks nobody.
#[test]
fn a_file_that_opens_by_itself_waits_for_the_user() {
    let state = |sender: &'static str| {
        let pair = pair(Console {
            asker_screen: sender,
            screens: vec!["mode default\n> "],
            ..Console::default()
        });
        pair.ask("Look at @notes", 1).unwrap().state
    };
    assert!(matches!(state("mode default\n> "), State::Held(reason) if reason.contains('@')));
    // This sender can open every file itself.
    assert_eq!(state("mode full\n> "), State::Sent);
}

fn held(console: Console) -> Pair {
    let pair = pair(Console {
        asker_screen: "mode default\n> ",
        ..console
    });
    let task = pair.ask("Which port?", 1).unwrap();
    assert!(matches!(task.state, State::Held(_)));
    pair
}

#[test]
fn a_held_message_goes_once_when_the_user_lets_it() {
    let pair = held(free());
    // It waits for the user, not for the receiver.
    assert!(matches!(pair.read(1).state, State::Held(_)));
    assert_eq!(pair.release(1).unwrap().state, State::Sent);
    let written = pair.console.writes();
    assert_eq!(written.len(), 2);
    assert!(written[0].contains("Which port?") && written[1] == "press Enter");
    assert_eq!(pair.release(1).unwrap_err().code, "not_held");
    assert_eq!(pair.release(2).unwrap_err().code, "not_found");
    let id = TaskId::from_number(1);
    assert_eq!(
        drop_task(&pair.tasks, TO, &id).unwrap_err().code,
        "not_held"
    );
    assert_eq!(pair.console.writes().len(), 2);
    pair.answers("Port 80.");
    assert!(matches!(pair.read(1).state, State::Done(_)));
}

/// The message ends the view of older rows. The user pressed the button, so that is fine.
#[test]
fn a_held_message_goes_while_somebody_looks_at_older_rows() {
    let pair = held(Console {
        scrolled: true,
        ..free()
    });
    assert_eq!(pair.release(1).unwrap().state, State::Sent);
}

/// The user can press the key that the reason names. The sender must not, so it reads another one.
#[test]
fn only_the_user_reads_how_to_free_the_terminal() {
    let reason = "the shell reads the pane";
    let mut pair = held(free());
    pair.console.stopped = true;
    let refused = pair.release(1).unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        ("permission_prompt", reason)
    );
    assert!(matches!(pair.read(1).state, State::Held(_)));
    let refused = pair.ask("Which port?", 2).unwrap_err();
    assert_eq!(refused.code, "waiting");
    assert!(!refused.message.contains(reason), "{}", refused.message);
}

/// The first device learned the new mode. The second one still shows the old card.
#[test]
fn a_card_that_is_out_of_date_releases_nothing() {
    let mut pair = held(Console {
        screens: vec!["mode plan\n> "],
        ..Console::default()
    });
    pair.console.screens = vec![FREE];
    for device in ["first", "second"] {
        let error = pair.release_after("plan", 1).unwrap_err();
        assert_eq!(error.code, "mode_changed", "{device}");
    }
    assert!(pair.console.writes().is_empty());
    // The receiver plans again, as the old card says.
    pair.console.screens = vec!["mode plan\n> "];
    let task = pair.release_after("plan", 1).unwrap();
    assert_eq!(task.state, State::Sent);
}

/// The user let a message go to a session that only plans. It may do everything now.
#[test]
fn a_release_counts_only_for_the_rights_that_the_user_saw() {
    let planning = || {
        held(Console {
            screens: vec!["mode plan\n> "],
            ..Console::default()
        })
    };
    let mut pair = planning();
    pair.console.screens = vec![FREE];
    let error = pair.release(1).unwrap_err();
    assert_eq!((error.code, error.kind), ("mode_changed", Kind::Conflict));
    assert!(pair.console.writes().is_empty());
    let task = pair.read(1);
    assert!(matches!(task.state, State::Held(_)));
    assert_eq!(task.to.rights, Rights::Full);
    // The user sees the new rights now, and decides once more.
    assert_eq!(pair.release(1).unwrap().state, State::Sent);
    // With the rights of the sender, the message would not have waited at all.
    let mut pair = planning();
    pair.console.screens = vec!["mode default\n> "];
    assert_eq!(pair.release(1).unwrap().state, State::Sent);
}

#[test]
fn a_dropped_message_never_goes() {
    let pair = held(free());
    let id = TaskId::from_number(1);
    let task = drop_task(&pair.tasks, TO, &id).unwrap();
    assert!(matches!(task.state, State::Rejected(_)));
    assert_eq!(pair.release(1).unwrap_err().code, "not_held");
    assert!(pair.console.writes().is_empty());
}

#[test]
fn a_release_that_cannot_go_now_can_go_later() {
    // Each of these stops the release before the text is in the pane.
    for (step, code) in [("status", ""), ("write", "tmux"), ("owner", "stale")] {
        let mut pair = held(free());
        match step {
            "status" => pair.console.activity = Activity::Busy,
            step => pair.console.broken = step,
        }
        let error = pair.release(1).unwrap_err();
        assert_eq!(error.code, if code.is_empty() { "busy" } else { code });
        assert!(matches!(pair.read(1).state, State::Held(_)), "{step}");
        pair.console.activity = Activity::Idle;
        pair.console.broken = "";
        assert_eq!(pair.release(1).unwrap().state, State::Sent);
    }
    // After that the outcome is uncertain, and nobody can release it again.
    for step in ["press Enter", "write"] {
        let mut pair = held(free());
        match step {
            "write" => pair.console.stuck = step,
            step => pair.console.broken = step,
        }
        assert_eq!(failed(&pair.release(1).unwrap()), "unconfirmed");
        assert_eq!(pair.release(1).unwrap_err().code, "not_held");
    }
}

#[test]
fn a_repeat_gets_the_first_task_and_no_second_paste() {
    let mut pair = pair(free());
    let first = pair.ask("Which port?", 1).unwrap();
    // The receiver works on it now. The repeat is still the same message.
    pair.console.activity = Activity::Busy;
    let again = pair.ask_as(FROM, TO, "Which port?", "r1", 2).unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(pair.console.writes().len(), 2);
    // The same id from another sender is another message.
    let other = Address {
        session: "s2",
        ..TO
    };
    let error = pair.ask_as(other, TO, "Which port?", "r1", 3).unwrap_err();
    assert_eq!(error.code, "busy");
    // The receiver is gone, and the sender still learns what became of its message.
    pair.console.gone = vec!["s1"];
    let again = pair.ask_as(FROM, TO, "Which port?", "r1", 4).unwrap();
    assert_eq!(again.id, first.id);
}

/// A sender that lost its connection asks again while the first message is on its way.
#[test]
fn a_repeat_that_waited_for_the_pane_sends_nothing() {
    let first = pair(free()).ask("Which port?", 1).unwrap();
    let tasks = Arc::new(Tasks::default());
    let (known, sent) = (tasks.clone(), first.clone());
    let console = Console {
        meanwhile: Some(Box::new(move || known.add(&sent, "r1").unwrap())),
        activity_now: Some(Activity::Busy),
        ..free()
    };
    let ask = Ask {
        queue: None,
        from: FROM,
        to: TO,
        text: "Which port?",
        request: "r1",
        number: 2,
    };
    let transcripts = Transcripts::default();
    let again = run(ask_agent(&console, &transcripts, &limits(), &tasks, ask)).unwrap();
    assert_eq!(again.id, first.id);
    assert!(console.writes().is_empty());
}

#[test]
fn the_next_message_waits_for_the_answer_and_not_for_somebody_who_reads_it() {
    let pair = pair(free());
    pair.ask("Which port?", 1).unwrap();
    assert_eq!(pair.ask("And which host?", 2).unwrap_err().code, "busy");
    pair.answers("Port 80.");
    // Nobody read the first answer, and the receiver is free all the same.
    assert_eq!(pair.ask("And which host?", 3).unwrap().state, State::Sent);
    assert!(matches!(pair.read(1).state, State::Done(_)));
}

/// The text may be in the pane, so the sender must not simply send it again.
#[test]
fn a_fault_after_the_paste_is_a_task_that_failed() {
    let dialog = Console {
        screens: vec![FREE, "Do you want to run it?"],
        ..Console::default()
    };
    let stuck = Console {
        stuck: "write",
        ..free()
    };
    let broken = Console {
        broken: "press Enter",
        ..free()
    };
    for (console, code) in [
        (dialog, "draft_only"),
        (stuck, "unconfirmed"),
        (broken, "unconfirmed"),
    ] {
        let pair = pair(console);
        assert_eq!(failed(&pair.ask("Which port?", 1).unwrap()), code);
        assert_eq!(failed(&pair.read(1)), code);
    }
    // The terminal says that a failed paste changed nothing. So nothing happened.
    let mut pair = pair(Console {
        broken: "write",
        ..free()
    });
    assert_eq!(pair.ask("Which port?", 1).unwrap_err().code, "tmux");
    assert!(pair.tasks.of("Local", "s1").is_empty());
    pair.console.broken = "";
    assert_eq!(pair.ask("Which port?", 2).unwrap().state, State::Sent);
}

/// The user decides when nobody can tell what a client lets its agent do.
#[test]
fn an_unknown_mode_never_lets_a_message_go() {
    let unknown = |sender: bool| {
        let mut pair = pair(Console {
            asker_screen: if sender { "> " } else { FREE },
            screens: vec![if sender { FREE } else { "> " }],
            ..Console::default()
        });
        pair.transcripts.asker.rights = Rights::Unknown;
        pair.transcripts.turns.lock().unwrap().rights = Rights::Unknown;
        pair.ask("Which port?", 1).unwrap().state
    };
    for sender in [true, false] {
        assert!(matches!(unknown(sender), State::Held(_)), "{sender}");
    }
}

#[test]
fn a_transcript_that_nobody_can_read_stops_only_who_needs_it() {
    // The sender could be the last step of a chain.
    let mut unsure = pair(free());
    unsure.transcripts.unreadable = ASKER;
    let error = unsure.ask("Which port?", 1).unwrap_err();
    assert_eq!(error.code, "transcript");
    assert!(unsure.console.writes().is_empty());
    // A new session has no transcript yet, and its screen shows the mode.
    let mut fresh = pair(free());
    fresh.transcripts.unreadable = "s1";
    assert_eq!(fresh.ask("Which port?", 1).unwrap().state, State::Sent);
    // Without a mode on the screen, nobody can tell what it may do.
    let mut hidden = pair(Console {
        screens: vec!["> "],
        ..Console::default()
    });
    hidden.transcripts.unreadable = "s1";
    let task = hidden.ask("Which port?", 1).unwrap();
    assert!(matches!(task.state, State::Held(_)));
}

fn enqueue(pair: &Pair, seconds: u64) -> Task {
    run(ask_agent(
        &pair.console,
        &pair.transcripts,
        &limits(),
        &pair.tasks,
        Ask {
            from: FROM,
            to: TO,
            text: "Which port?",
            request: "stable",
            number: 71,
            queue: Some(std::time::Duration::from_secs(seconds)),
        },
    ))
    .unwrap()
}

fn retry(pair: &Pair, task: &Task) -> Task {
    run(retry_queued(
        &pair.console,
        &pair.transcripts,
        &limits(),
        &pair.tasks,
        task,
        || true,
    ))
    .unwrap()
}

#[test]
fn queued_messages_wait_for_a_clear_prompt_and_send_once() {
    let mut pair = pair(Console {
        activity_now: Some(Activity::Busy),
        ..free()
    });
    let first = enqueue(&pair, 60);
    assert!(matches!(first.state, State::Queued(_)));
    assert_eq!(enqueue(&pair, 60), first);
    assert_eq!(pair.read(71), first);
    for block in [
        Console {
            activity_now: Some(Activity::Waiting),
            ..free()
        },
        Console {
            screens: vec!["mode full\n> draft"],
            ..free()
        },
        Console {
            dialog: Ok(Some("permission prompt")),
            ..free()
        },
    ] {
        pair.console = block;
        assert_eq!(retry(&pair, &first).state, first.state);
        assert!(pair.console.writes().is_empty());
    }
    pair.console = free();
    assert_eq!(retry(&pair, &first).state, State::Sent);
    assert_eq!(enqueue(&pair, 60).state, State::Sent);
    assert_eq!(pair.console.writes().len(), 2);
    assert!(pair.tasks.cancel(TO, &first.id, ASKER).is_none());
}

#[test]
fn cancel_and_deadline_win_before_the_paste() {
    for seconds in [60, 0] {
        let mut pair = pair(Console {
            activity_now: Some(Activity::Busy),
            ..free()
        });
        let first = enqueue(&pair, seconds);
        assert!(pair.tasks.cancel(TO, &first.id, "other").is_none());
        if seconds > 0 {
            assert_eq!(
                pair.tasks.cancel(TO, &first.id, ASKER).unwrap().state,
                State::Canceled
            );
        }
        pair.console = free();
        assert!(retry(&pair, &first).state.is_final());
        assert!(pair.console.writes().is_empty());
    }
}
#[test]
fn a_queued_question_still_requires_approval() {
    let mut pair = pair(Console {
        asker_screen: "mode default\n> ",
        activity_now: Some(Activity::Busy),
        ..free()
    });
    let task = enqueue(&pair, 60);
    pair.console = Console {
        asker_screen: "mode default\n> ",
        ..free()
    };
    assert!(matches!(retry(&pair, &task).state, State::Held(_)));
    assert!(pair.console.writes().is_empty());
}

/// A message that waits for a receiver that was busy when it came.
fn waiting() -> (Pair, Task) {
    let pair = pair(Console {
        activity_now: Some(Activity::Busy),
        ..free()
    });
    let task = enqueue(&pair, 60);
    (pair, task)
}

#[test]
fn a_queued_message_waits_while_the_machine_does_not_answer() {
    let (mut pair, first) = waiting();
    for silent in [
        Console {
            offline: true,
            ..free()
        },
        Console {
            blind: true,
            ..free()
        },
        Console {
            broken: "look",
            ..free()
        },
        Console {
            stuck: "look",
            ..free()
        },
        Console {
            dialog: Err("no answer"),
            ..free()
        },
        Console {
            agent: Some(&THREADED),
            confirmed: false,
            ..free()
        },
    ] {
        pair.console = silent;
        assert_eq!(retry(&pair, &first).state, first.state);
        assert!(pair.console.writes().is_empty());
    }
    pair.console = free();
    assert_eq!(retry(&pair, &first).state, State::Sent);
    assert_eq!(pair.console.writes().len(), 2);
}

#[test]
fn a_queued_message_ends_when_its_receiver_is_gone() {
    let (mut pair, first) = waiting();
    pair.console = Console {
        gone: vec!["s1"],
        ..free()
    };
    assert_eq!(failed(&retry(&pair, &first)), "not_found");
}

/// Nobody knows what reached the pane, so the message never goes out again.
#[test]
fn a_line_that_drops_during_the_paste_ends_the_message() {
    for step in ["write", "press"] {
        let (mut pair, first) = waiting();
        pair.console = Console {
            broken: step,
            ..free()
        };
        assert!(matches!(retry(&pair, &first).state, State::Failed(_)));
        pair.console = free();
        assert!(retry(&pair, &first).state.is_final());
        assert!(pair.console.writes().is_empty());
    }
}
