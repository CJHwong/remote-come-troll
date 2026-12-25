//! What the rows of Pi tell about the turns of the conversation.
use super::{end, words};
use crate::timeline::{Timeline, str_at};
use serde_json::Value;

pub(super) fn follow(timeline: &mut Timeline, row: &Value) {
    let message = &row["message"];
    match (str_at(row, "type"), str_at(message, "role")) {
        // Pi writes a queued message only when a turn takes it. If no turn runs, it is new.
        ("message", "user") => {
            let waited = timeline.turns.is_running();
            timeline.turns.message(&words(&message["content"]), waited);
        }
        ("message", "assistant") => {
            str_at(row, "id").clone_into(&mut timeline.turn);
            said(timeline, message);
        }
        // An extension leaves a note for the agent, and it can start a turn with it.
        ("custom_message", _) => timeline.turns.concluded(),
        // Pi takes a broken reply out of the context, and tries again. Version 0.84 writes no
        // such row, so there only the next reply shows it.
        ("context_edit", _) if takes_out_last_reply(timeline, row) => timeline.turns.resumed(),
        _ => (),
    }
}

fn said(timeline: &mut Timeline, message: &Value) {
    match end(message) {
        "stop" | "length" => timeline.turns.ended(&words(&message["content"])),
        "aborted" => timeline.turns.stopped(),
        "error" => timeline.turns.faltered(),
        _ => timeline.turns.resumed(),
    }
}

fn takes_out_last_reply(timeline: &Timeline, row: &Value) -> bool {
    row["replacement"].is_null()
        && !timeline.turn.is_empty()
        && row["targetId"] == timeline.turn.as_str()
}

#[cfg(test)]
mod tests {
    use crate::{find, timeline::Timeline};
    use rc_troll_core::l1_entities::{
        envelope::{Envelope, TaskId},
        rights::Rights,
        turns::Phase::{self, *},
    };
    use serde_json::{Value, json};

    fn ask(number: u32) -> String {
        let envelope = Envelope {
            task: TaskId::from_number(number),
            step: 2,
            title: "Fix login".into(),
            agent: "claude".into(),
            host: "Local".into(),
        };
        envelope.seal("Which port?")
    }
    fn user(text: &str) -> Value {
        json!({"type":"message","id":"u","message":{"role":"user","content":[{"type":"text","text":text}]}})
    }
    fn reply(id: &str, stop: &str, text: &str) -> Value {
        json!({"type":"message","id":id,"message":{"role":"assistant","stopReason":stop,
            "content":[{"type":"text","text":text}]}})
    }
    fn last(text: &str) -> Value {
        reply("r", "stop", text)
    }
    fn result() -> Value {
        json!({"type":"message","id":"t","message":{"role":"toolResult","toolCallId":"c","content":[]}})
    }
    fn take_out(id: &str) -> Value {
        json!({"type":"context_edit","id":"e","targetId":id,"replacement":null})
    }
    fn feed(timeline: &mut Timeline, rows: &[Value]) {
        for row in rows {
            timeline.feed(format!("{row}\n").as_bytes(), 0);
        }
    }
    fn after(rows: &[Value]) -> Timeline {
        let mut timeline = Timeline::new(find("pi").unwrap(), String::new());
        feed(&mut timeline, rows);
        timeline
    }
    fn course(timeline: &Timeline, number: u32) -> (Phase, String, bool) {
        let course = timeline.turns.find(&TaskId::from_number(number));
        let course = course.expect("a known message");
        let words = course.words.as_ref().map(|reply| reply.text.clone());
        (course.phase, words.unwrap_or_default(), course.mixed)
    }
    fn is(phase: Phase, words: &str, mixed: bool) -> (Phase, String, bool) {
        (phase, words.into(), mixed)
    }

    #[test]
    fn a_turn_ends_with_the_last_reply() {
        let mut timeline = after(&[user(&ask(1)), reply("a", "toolUse", "I look."), result()]);
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.step(), 2);
        feed(&mut timeline, &[last("Port 80.")]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
        feed(&mut timeline, &[user("Deploy"), last("Done.")]);
        assert_eq!(course(&timeline, 1), is(Closed, "Port 80.", false));
        let timeline = after(&[user(&ask(1)), reply("a", "length", "Port 8")]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 8", false));
    }

    #[test]
    fn a_message_during_a_turn_joins_it_and_a_later_one_does_not() {
        let timeline = after(&[
            user(&ask(1)),
            reply("a", "toolUse", ""),
            result(),
            user(&ask(2)),
            last("Both."),
        ]);
        assert_eq!(course(&timeline, 1), is(Ended, "Both.", true));
        assert_eq!(course(&timeline, 2), is(Ended, "Both.", true));
        let timeline = after(&[user(&ask(1)), last("One."), user(&ask(2)), last("Two.")]);
        assert_eq!(course(&timeline, 1), is(Closed, "One.", false));
        assert_eq!(course(&timeline, 2), is(Ended, "Two.", false));
    }

    #[test]
    fn escape_stops_the_turn() {
        // The older version calls it an error when a tool ran.
        let mut older = reply("a", "error", "");
        older["message"]["errorMessage"] = "This operation was aborted".into();
        for row in [
            reply("a", "aborted", ""),
            reply("a", "aborted", "Half an"),
            older,
        ] {
            let timeline = after(&[user(&ask(1)), row]);
            assert_eq!(course(&timeline, 1), is(Stopped, "", false));
            assert!(!timeline.turns.is_running());
        }
    }

    /// The newer version names the reply that it takes out. The older one writes only replies.
    #[test]
    fn a_repeated_try_goes_on_with_the_same_message() {
        for (marks, next) in [
            (true, "stop"),
            (true, "toolUse"),
            (false, "stop"),
            (false, "toolUse"),
        ] {
            let mut timeline = after(&[user(&ask(1))]);
            for id in ["a", "b"] {
                feed(&mut timeline, &[reply(id, "error", "")]);
                assert_eq!(course(&timeline, 1), is(Faltered, "", false));
                if marks {
                    feed(&mut timeline, &[take_out(id)]);
                    assert_eq!(course(&timeline, 1), is(Running, "", false));
                }
            }
            feed(
                &mut timeline,
                &[reply("c", next, "I look."), last("Port 80.")],
            );
            assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
        }
        // A person writes while Pi waits for its next try.
        let timeline = after(&[
            user(&ask(1)),
            reply("a", "error", ""),
            take_out("a"),
            user("And the host"),
            last("Both."),
        ]);
        assert_eq!(course(&timeline, 1), is(Ended, "Both.", true));
    }

    /// For example a timer, or the report of a helper that works in the background.
    #[test]
    fn a_turn_that_an_extension_starts_does_not_change_the_answer() {
        let note = json!({"type":"custom_message","customType":"timer","content":"It rings."});
        let mut timeline = after(&[user(&ask(1)), last("Port 80."), note.clone()]);
        assert_eq!(course(&timeline, 1), is(Closed, "Port 80.", false));
        assert!(!timeline.turns.is_running());
        let rows = [reply("b", "toolUse", ""), result(), last("The timer rang.")];
        feed(&mut timeline, &rows);
        assert_eq!(course(&timeline, 1), is(Closed, "Port 80.", false));
        // A note in the middle of the turn, or before a new try, ends nothing.
        for (stop, phase) in [("toolUse", Running), ("error", Faltered)] {
            let mut timeline = after(&[user(&ask(1)), reply("a", stop, ""), note.clone()]);
            assert_eq!(course(&timeline, 1), is(phase, "", false));
            feed(&mut timeline, &[last("Port 80.")]);
            assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
        }
    }

    #[test]
    fn the_last_error_stays_an_error() {
        let mut timeline = after(&[user(&ask(1)), reply("a", "error", "")]);
        // An extension can edit another row.
        feed(&mut timeline, &[take_out("other")]);
        assert_eq!(course(&timeline, 1), is(Faltered, "", false));
        feed(&mut timeline, &[user("Go on"), last("Other words.")]);
        assert_eq!(course(&timeline, 1), is(Failed, "", false));
    }

    #[test]
    fn pi_has_full_rights_before_the_first_row() {
        let mut timeline = after(&[]);
        assert_eq!(timeline.turns.rights, Rights::Full);
        feed(&mut timeline, &[user("Hello"), last("Hi.")]);
        assert_eq!(timeline.turns.rights, Rights::Full);
        let claude = Timeline::new(find("claude").unwrap(), String::new());
        assert_eq!(claude.turns.rights, Rights::Unknown);
    }

    #[test]
    fn other_rows_change_nothing() {
        let mut timeline = after(&[user(&ask(1))]);
        for row in [
            json!({"type":"message","message":{"role":"bashExecution","command":"ls"}}),
            json!({"type":"message","message":{"role":"system","content":"Be kind."}}),
            json!({"type":"compaction","summary":"They talked."}),
            json!({"type":"session_info","name":"Fix login"}),
            json!({"type":"context_edit","replacement":null}),
            json!({"type":"new","message":{"role":"new"}}),
            json!({"type":"message"}),
            json!({}),
            json!([]),
        ] {
            feed(&mut timeline, &[row]);
        }
        assert_eq!(course(&timeline, 1), is(Running, "", false));
    }
}
