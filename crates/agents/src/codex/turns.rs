//! What the records of Codex tell about the turns of the conversation.
use crate::timeline::{Timeline, blocks, join, str_at};
use rc_troll_core::l1_entities::rights::Rights;
use serde_json::Value;

pub(super) fn follow(timeline: &mut Timeline, record: &Value) {
    let payload = &record["payload"];
    match (str_at(record, "type"), str_at(payload, "type")) {
        ("turn_context", _) => settings(timeline, payload),
        ("event_msg", "thread_settings_applied") => settings(timeline, &payload["thread_settings"]),
        ("event_msg", "item_completed") => message(timeline, payload),
        ("event_msg", "task_complete") if is_current(timeline, payload) => {
            if payload["error"].is_null() {
                timeline.turns.ended(str_at(payload, "last_agent_message"));
            } else {
                timeline.turns.failed();
            }
        }
        ("event_msg", "turn_aborted") if is_current(timeline, payload) => timeline.turns.stopped(),
        _ => (),
    }
}

/// A turn without a message, such as a review, says nothing about the last message.
fn is_current(timeline: &Timeline, payload: &Value) -> bool {
    !timeline.turn.is_empty() && payload["turn_id"] == timeline.turn.as_str()
}

/// Codex writes a message when a turn takes it. A second one in the same turn has waited.
fn message(timeline: &mut Timeline, payload: &Value) {
    let item = &payload["item"];
    let turn = str_at(payload, "turn_id");
    if item["type"] != "UserMessage" || turn.is_empty() {
        return;
    }
    let waited = timeline.turn == turn;
    turn.clone_into(&mut timeline.turn);
    let text = join(&item["content"], &["text"]);
    timeline.turns.message(&text, waited);
}

fn settings(timeline: &mut Timeline, settings: &Value) {
    if settings["approval_policy"].is_null() && settings["permission_profile"].is_null() {
        return;
    }
    timeline.turns.rights = rights(settings).unwrap_or_default();
}
fn rights(settings: &Value) -> Option<Rights> {
    let approval = settings["approval_policy"].as_str()?;
    let profile = &settings["permission_profile"];
    if profile["type"] == "disabled" {
        return (approval == "never").then_some(Rights::Full);
    }
    if profile["type"] != "managed" {
        return None;
    }
    let reviewer = settings["approvals_reviewer"].as_str()?;
    let entries = blocks(&profile["file_system"]["entries"]);
    let sandbox = if entries.iter().any(|entry| entry["access"] == "write") {
        "workspace-write"
    } else if !entries.is_empty() && entries.iter().all(|entry| entry["access"] == "read") {
        "read-only"
    } else {
        return None;
    };
    Some(Rights::Limited(format!(
        "{sandbox}, {approval}, {reviewer}"
    )))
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
            step: 1,
            title: "Fix login".into(),
            agent: "claude".into(),
            host: "Local".into(),
        };
        envelope.seal("Which port?")
    }
    fn event(payload: Value) -> Value {
        json!({"timestamp":"t","type":"event_msg","payload":payload})
    }
    fn message(turn: &str, text: &str) -> Value {
        event(
            json!({"type":"item_completed","thread_id":"thread","turn_id":turn,
            "item":{"type":"UserMessage","id":"i","content":[{"type":"text","text":text,"text_elements":[]}]}}),
        )
    }
    fn end(turn: &str, words: &str) -> Value {
        event(json!({"type":"task_complete","turn_id":turn,"last_agent_message":words}))
    }
    fn feed(timeline: &mut Timeline, records: &[Value]) {
        for record in records {
            timeline.feed(format!("{record}\n").as_bytes(), 0);
        }
    }
    fn after(records: &[Value]) -> Timeline {
        let mut timeline = Timeline::new(find("codex").unwrap(), String::new());
        feed(&mut timeline, records);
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
    fn a_turn_ends_with_the_last_words_of_codex() {
        let mut timeline = after(&[
            event(json!({"type":"task_started","turn_id":"t1"})),
            message("t1", &ask(1)),
            // The same text as input for the model is not one more message.
            json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":ask(1)}]}}),
            event(json!({"type":"item_completed","turn_id":"t1",
                "item":{"type":"AgentMessage","content":[{"type":"Text","text":"On the way."}]}})),
        ]);
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.step(), 1);
        feed(&mut timeline, &[end("t1", "Port 80.")]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
        feed(
            &mut timeline,
            &[message("t2", "Deploy"), end("t2", "Done.")],
        );
        assert_eq!(course(&timeline, 1), is(Closed, "Port 80.", false));
    }

    #[test]
    fn a_second_message_in_a_turn_shares_its_reply() {
        let timeline = after(&[
            message("t1", &ask(1)),
            message("t1", "And the host"),
            end("t1", "Both."),
        ]);
        assert_eq!(course(&timeline, 1), is(Ended, "Both.", true));
    }

    #[test]
    fn an_error_counts_before_the_words() {
        let error = json!({"message":"made up","codex_error_info":"other"});
        for words in [Value::Null, "Half".into()] {
            let failed = json!({"type":"task_complete","turn_id":"t1","last_agent_message":words,"error":error});
            let timeline = after(&[message("t1", &ask(1)), event(failed)]);
            assert_eq!(course(&timeline, 1), is(Failed, "", false));
        }
        let no_error =
            json!({"type":"task_complete","turn_id":"t1","last_agent_message":"Yes.","error":null});
        let timeline = after(&[message("t1", &ask(1)), event(no_error)]);
        assert_eq!(course(&timeline, 1), is(Ended, "Yes.", false));
    }

    #[test]
    fn escape_stops_the_turn_and_a_waiting_message_starts_the_next() {
        let aborted = json!({"type":"turn_aborted","turn_id":"t1","reason":"interrupted"});
        let timeline = after(&[
            message("t1", &ask(1)),
            event(aborted),
            message("t2", &ask(2)),
            end("t2", "Two."),
        ]);
        assert_eq!(course(&timeline, 1), is(Stopped, "", false));
        assert_eq!(course(&timeline, 2), is(Ended, "Two.", false));
    }

    /// Codex can run a turn without a message, for example a review.
    #[test]
    fn a_turn_without_a_message_does_not_change_the_reply() {
        let timeline = after(&[
            message("t1", &ask(1)),
            end("t1", "Port 80."),
            event(json!({"type":"task_started","turn_id":"t2"})),
            end("t2", "Reviewed."),
            event(json!({"type":"turn_aborted","turn_id":"t3"})),
        ]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
    }

    #[test]
    fn the_newest_settings_name_the_rights() {
        let managed = |access: &[&str]| {
            let entries: Vec<_> = access.iter().map(|a| json!({"access":a})).collect();
            json!({"type":"managed","file_system":{"type":"restricted","entries":entries}})
        };
        let fields = |profile: Value, approval: Value| json!({"approval_policy":approval,"approvals_reviewer":"user","permission_profile":profile});
        let limited = |name: &str| Rights::Limited(name.into());
        let disabled = || json!({"type":"disabled"});
        for (profile, approval, rights) in [
            (disabled(), json!("never"), Rights::Full),
            (disabled(), json!("on-request"), Rights::Unknown),
            (
                managed(&["read", "write"]),
                json!("on-request"),
                limited("workspace-write, on-request, user"),
            ),
            (
                managed(&["read"]),
                json!("never"),
                limited("read-only, never, user"),
            ),
            (managed(&["read", "deny"]), json!("never"), Rights::Unknown),
            (managed(&[]), json!("never"), Rights::Unknown),
            (managed(&["read"]), json!({"granular":{}}), Rights::Unknown),
            (json!({"type":"new"}), json!("never"), Rights::Unknown),
            (Value::Null, json!("never"), Rights::Unknown),
        ] {
            let settings = fields(profile, approval);
            // Whatever an older record says, the newest one counts.
            let full = fields(disabled(), json!("never"));
            let other = fields(managed(&["read"]), json!("untrusted"));
            let context = json!({"type":"turn_context","payload":settings});
            let applied =
                event(json!({"type":"thread_settings_applied","thread_settings":settings}));
            for record in [context, applied] {
                for before in [&full, &other] {
                    let before = json!({"type":"turn_context","payload":before});
                    let timeline = after(&[before, record.clone()]);
                    assert_eq!(timeline.turns.rights, rights, "{record}");
                }
            }
        }
    }

    #[test]
    fn an_old_record_without_the_fields_changes_nothing() {
        let mut timeline = after(&[
            json!({"type":"turn_context","payload":{"approval_policy":"never",
                "approvals_reviewer":"user","permission_profile":{"type":"disabled"}}}),
            message("t1", &ask(1)),
        ]);
        for record in [
            event(json!({"type":"user_message","message":"Hello"})),
            event(json!({"type":"item_completed"})),
            event(json!({"type":"item_completed","item":{"type":"UserMessage"}})),
            event(json!({"type":"task_complete","last_agent_message":"Old."})),
            event(json!({"type":"turn_aborted"})),
            event(json!({"type":"thread_settings_applied"})),
            json!({"type":"turn_context","payload":{"cwd":"/tmp"}}),
            json!({"type":"turn_context"}),
            json!({"type":"event_msg"}),
            json!({}),
            json!([]),
        ] {
            feed(&mut timeline, &[record]);
        }
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.rights, Rights::Full);
    }
}
