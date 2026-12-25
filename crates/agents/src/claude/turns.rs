//! What the records of Claude Code tell about the turns of the conversation.
use super::{clean_user_text, rights};
use crate::timeline::{Timeline, join, str_at};
use rc_troll_core::l1_entities::turns::Turns;
use serde_json::Value;

const NOTICE: &str = "<task-notification>";

pub(super) fn follow(timeline: &mut Timeline, record: &Value) {
    if record["isSidechain"] == true {
        return;
    }
    let turns = &mut timeline.turns;
    match str_at(record, "type") {
        "permission-mode" => mode(turns, record),
        "queue-operation" => queue(turns, record),
        "attachment" => joined(turns, &record["attachment"]),
        "assistant" => said(timeline, record),
        "user" => {
            mode(turns, record);
            user(turns, record);
        }
        _ => (),
    }
}

fn mode(turns: &mut Turns, record: &Value) {
    if let Some(mode) = record["permissionMode"].as_str() {
        turns.rights = rights(mode);
    }
}

/// A notice that background work ended. One without a status only reports, and the work
/// goes on.
struct Notice<'a> {
    task: &'a str,
    ended: bool,
}
fn notice(text: &str) -> Option<Notice<'_>> {
    let body = text.trim_start().strip_prefix(NOTICE)?;
    let (_, rest) = body.split_once("<task-id>")?;
    let (task, rest) = rest.split_once("</task-id>")?;
    // The words of the work itself come later, and they can hold every tag.
    let head = rest.split("<summary>").next().unwrap_or(rest);
    Some(Notice {
        task: task.trim(),
        ended: head.contains("<status>"),
    })
}
fn taken(turns: &mut Turns, text: &str) {
    match notice(text) {
        Some(notice) if notice.ended => turns.helper_taken(notice.task),
        Some(notice) => turns.helper_reports(notice.task),
        None => (),
    }
}

fn queue(turns: &mut Turns, record: &Value) {
    let text = str_at(record, "content");
    match str_at(record, "operation") {
        "enqueue" => match notice(text) {
            Some(notice) => turns.helper_reports(notice.task),
            None => turns.queued(&clean_user_text(text)),
        },
        "popAll" => turns.withdrawn(&clean_user_text(text)),
        _ => (),
    }
}

/// The running turn took something that waited. No other record of it follows.
fn joined(turns: &mut Turns, attachment: &Value) {
    if attachment["type"] != "queued_command" {
        return;
    }
    let text = words(&attachment["prompt"]);
    match str_at(attachment, "commandMode") {
        "prompt" => turns.message(&clean_user_text(&text), true),
        "task-notification" => taken(turns, &text),
        _ => (),
    }
}

fn words(content: &Value) -> String {
    match content.as_str() {
        Some(text) => text.to_owned(),
        None => join(content, &["text"]),
    }
}

/// Claude Code writes one record for each block of a reply, all with the id of the reply.
fn said(timeline: &mut Timeline, record: &Value) {
    if record["isApiErrorMessage"] == true {
        timeline.turns.failed();
        return;
    }
    let message = &record["message"];
    let id = str_at(message, "id");
    let (reply, text) = &mut timeline.reply;
    if id.is_empty() || reply != id {
        id.clone_into(reply);
        text.clear();
    }
    let more = words(&message["content"]);
    if !text.is_empty() && !more.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(&more);
    if message["stop_reason"] == "end_turn" {
        timeline.turns.ended(text);
    }
}

fn user(turns: &mut Turns, record: &Value) {
    helper(turns, &record["toolUseResult"]);
    let content = &record["message"]["content"];
    if !record["interruptedMessageId"].is_null() {
        if words(content).starts_with("[Request interrupted by user") {
            turns.stopped();
        }
        return;
    }
    // The client writes its own summary into a turn that goes on, with the origin of the turn.
    if record["isCompactSummary"] == true {
        return;
    }
    // The output of a shell command that a person typed has no `origin`, but the agent
    // answers it, so it starts a turn too.
    let origin = [&record["origin"]["kind"], &record["turnOrigin"]];
    match origin.into_iter().find_map(Value::as_str) {
        None => (),
        Some("task-notification") => taken(turns, &words(content)),
        Some(_) => {
            let waited = record["promptSource"] == "queued";
            turns.message(&clean_user_text(&words(content)), waited);
        }
    }
}

/// Background work that the result of a tool names. The text of the result has the same id,
/// but a command can print any text, and it cannot write this field.
fn helper(turns: &mut Turns, result: &Value) {
    if let Some(command) = result["backgroundTaskId"].as_str() {
        turns.helper_started(command);
    }
    if result["status"] == "async_launched"
        && let Some(id) = ["agentId", "taskId"]
            .iter()
            .find_map(|k| result[k].as_str())
    {
        turns.helper_started(id);
    }
    // A stopped agent still sends its notice, and a stopped command sends none.
    if let (Some(id), Some(kind)) = (result["task_id"].as_str(), result["task_type"].as_str())
        && kind != "local_agent"
        && str_at(result, "message").starts_with("Successfully stopped")
    {
        turns.helper_taken(id);
    }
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
            agent: "codex".into(),
            host: "Local".into(),
        };
        envelope.seal("Which port?")
    }
    fn typed(text: &str) -> Value {
        json!({"isSidechain":false,"type":"user","message":{"role":"user","content":text},
            "permissionMode":"default","origin":{"kind":"human"},"promptSource":"typed","turnOrigin":"human"})
    }
    fn waited(text: &str) -> Value {
        let mut record = typed(text);
        record["promptSource"] = "queued".into();
        record
    }
    fn queue(operation: &str, text: &str) -> Value {
        json!({"type":"queue-operation","operation":operation,"content":text})
    }
    fn joined(mode: &str, prompt: Value) -> Value {
        json!({"isSidechain":false,"type":"attachment","attachment":{"type":"queued_command",
            "prompt":prompt,"commandMode":mode,"origin":{"kind":"human"}}})
    }
    fn said(id: &str, stop: Value, block: Value) -> Value {
        json!({"isSidechain":false,"type":"assistant",
            "message":{"id":id,"role":"assistant","content":[block],"stop_reason":stop}})
    }
    fn text(words: &str) -> Value {
        json!({"type":"text","text":words})
    }
    fn end(words: &str) -> Value {
        said(words, json!("end_turn"), text(words))
    }
    fn result(details: Value) -> Value {
        json!({"isSidechain":false,"type":"user","message":{"role":"user","content":[
            {"tool_use_id":"call","type":"tool_result","content":"Command running in background with ID: quoted."}]},
            "toolUseResult":details})
    }
    fn command(id: &str) -> Value {
        result(json!({"stdout":"","stderr":"","interrupted":false,"backgroundTaskId":id}))
    }
    fn stopped(id: &str, kind: &str) -> Value {
        let message = format!("Successfully stopped task: {id} (made up)");
        result(json!({"message":message,"task_id":id,"task_type":kind}))
    }
    fn notice(id: &str) -> String {
        format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<summary>Done</summary>\n</task-notification>"
        )
    }
    fn woken(id: &str) -> Value {
        json!({"isSidechain":false,"type":"user","message":{"role":"user","content":notice(id)},
            "permissionMode":"default","origin":{"kind":"task-notification"},"promptSource":"system"})
    }
    fn interrupted(words: &str) -> Value {
        json!({"isSidechain":false,"type":"user","interruptedMessageId":"m1",
            "message":{"role":"user","content":[{"type":"text","text":words}]}})
    }
    fn feed(timeline: &mut Timeline, records: &[Value]) {
        for record in records {
            timeline.feed(format!("{record}\n").as_bytes(), 0);
        }
    }
    fn after(records: &[Value]) -> Timeline {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        feed(&mut timeline, records);
        timeline
    }
    /// The phase of a message, the last words in its turn, and whether another one joined.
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
    fn the_reply_is_every_text_of_the_last_message() {
        let tool = json!({"type":"tool_use","id":"call","name":"Bash","input":{"command":"ls"}});
        let thinking = json!({"type":"thinking","thinking":"Hm"});
        let mut timeline = after(&[
            typed(&ask(1)),
            said("m1", json!("tool_use"), text("On the way.")),
            said("m1", json!("tool_use"), tool),
            result(json!({"stdout":"a","stderr":""})),
        ]);
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.step(), 2);
        feed(
            &mut timeline,
            &[
                said("m2", json!("end_turn"), thinking),
                said("m2", json!("end_turn"), text("Port 80.")),
                said("m2", json!("end_turn"), text("And 443.")),
            ],
        );
        let both = "Port 80.\n\nAnd 443.";
        assert_eq!(course(&timeline, 1), is(Ended, both, false));
        feed(&mut timeline, &[typed("Now deploy it"), end("Deployed.")]);
        assert_eq!(course(&timeline, 1), is(Closed, both, false));
        assert_eq!(timeline.turns.step(), 0);
    }

    #[test]
    fn a_message_during_a_turn_joins_it_or_waits_for_its_end() {
        let prompt = json!([{"type":"text","text":ask(2)}]);
        let mut timeline = after(&[typed("Hello"), queue("enqueue", &ask(2))]);
        assert_eq!(course(&timeline, 2), is(Queued, "", false));
        feed(&mut timeline, &[joined("prompt", prompt), end("Both.")]);
        assert_eq!(course(&timeline, 2), is(Ended, "Both.", true));

        // Two that waited until the turn ended share the next answer.
        let timeline = after(&[
            typed(&ask(1)),
            queue("enqueue", &ask(2)),
            queue("enqueue", &ask(3)),
            end("One."),
            json!({"type":"queue-operation","operation":"dequeue"}),
            waited(&ask(2)),
            waited(&ask(3)),
            end("Two."),
        ]);
        assert_eq!(course(&timeline, 1), is(Closed, "One.", false));
        assert_eq!(course(&timeline, 2), is(Ended, "Two.", true));
        assert_eq!(course(&timeline, 3), is(Ended, "Two.", true));
    }

    /// Claude Code can run out of context in any turn. It then writes a summary for itself,
    /// which has the origin of the turn, and goes on with the same work.
    #[test]
    fn a_compaction_is_no_new_message() {
        let mut summary = typed("This session continues from an earlier one.");
        summary["isCompactSummary"] = true.into();
        summary["isVisibleInTranscriptOnly"] = true.into();
        summary["promptSource"] = Value::Null;
        summary["origin"] = Value::Null;
        let mut timeline = after(&[
            typed(&ask(1)),
            result(json!({"stdout":"a","stderr":""})),
            json!({"type":"system","subtype":"compact_boundary","isSidechain":false}),
            summary,
        ]);
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.step(), 2);
        feed(&mut timeline, &[end("Port 80.")]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
    }

    #[test]
    fn a_message_taken_back_was_stopped() {
        let timeline = after(&[
            typed("Hello"),
            queue("enqueue", &ask(1)),
            queue("popAll", &ask(1)),
            end("Hi."),
        ]);
        assert_eq!(course(&timeline, 1), is(Stopped, "", false));
    }

    #[test]
    fn an_error_of_the_model_is_no_reply() {
        let mut error = said("e1", json!("stop_sequence"), text("API Error: 500"));
        error["isApiErrorMessage"] = true.into();
        let timeline = after(&[typed(&ask(1)), error]);
        assert_eq!(course(&timeline, 1), is(Failed, "", false));
        assert!(!timeline.turns.is_running());
    }

    #[test]
    fn escape_stops_the_turn() {
        for words in [
            "[Request interrupted by user]",
            "[Request interrupted by user for tool use]",
        ] {
            let half = said("m1", Value::Null, text("Half an"));
            let timeline = after(&[typed(&ask(1)), half, interrupted(words)]);
            assert_eq!(course(&timeline, 1), is(Stopped, "", false), "{words}");
        }
        // Before the first word, only the next message shows it.
        let timeline = after(&[typed(&ask(1)), typed("Go on"), end("Other words.")]);
        assert_eq!(course(&timeline, 1), is(Stopped, "", false));
        // A person can type these words.
        let timeline = after(&[typed(&ask(1)), typed("[Request interrupted by user]")]);
        assert!(timeline.turns.is_running());
    }

    #[test]
    fn background_work_wakes_the_agent_for_the_same_message() {
        let agent = json!({"isAsync":true,"status":"async_launched","agentId":"work"});
        let flow = json!({"status":"async_launched","taskId":"work","runId":"run"});
        for start in [command("work"), result(agent), result(flow)] {
            let mut timeline = after(&[typed(&ask(1)), start, end("It runs.")]);
            assert_eq!(course(&timeline, 1), is(Resting, "It runs.", false));
            feed(&mut timeline, &[queue("enqueue", &notice("work"))]);
            assert_eq!(course(&timeline, 1).0, Running);
            feed(&mut timeline, &[woken("work"), end("It passed.")]);
            assert_eq!(course(&timeline, 1), is(Ended, "It passed.", false));
        }
        // The notice comes while the agent works, and the turn takes it.
        let timeline = after(&[
            typed(&ask(1)),
            command("work"),
            queue("enqueue", &notice("work")),
            joined("task-notification", notice("work").into()),
            end("It passed."),
        ]);
        assert_eq!(course(&timeline, 1), is(Ended, "It passed.", false));
        // The text of a result can quote anything.
        let quoted = result(json!({"stdout":"","stderr":""}));
        let timeline = after(&[typed(&ask(1)), quoted, end("Read it.")]);
        assert_eq!(course(&timeline, 1).0, Ended);
    }

    #[test]
    fn a_report_without_an_end_keeps_the_work_open() {
        let report = "<task-notification>\n<task-id>work</task-id>\n<summary>Waits for <status> input</summary>\n</task-notification>";
        let mut record = woken("work");
        record["message"]["content"] = report.into();
        let mut timeline = after(&[typed(&ask(1)), command("work"), end("It runs."), record]);
        assert_eq!(course(&timeline, 1).0, Running);
        feed(&mut timeline, &[end("It asks.")]);
        assert_eq!(course(&timeline, 1), is(Resting, "It asks.", false));
    }

    /// A stopped command sends no notice, so nothing would end the wait for it.
    #[test]
    fn a_stopped_command_does_not_come_back_but_a_stopped_agent_does() {
        for (kind, phase) in [("local_bash", Ended), ("local_agent", Resting)] {
            let timeline = after(&[
                typed(&ask(1)),
                command("work"),
                stopped("work", kind),
                end("Stopped it."),
            ]);
            assert_eq!(course(&timeline, 1), is(phase, "Stopped it.", false));
        }
    }

    /// The reply must stay the reply when a person goes on with a command.
    #[test]
    fn a_command_of_a_person_starts_the_next_turn() {
        let mut slash =
            typed("<command-message>greet</command-message>\n<command-name>/greet</command-name>");
        slash.as_object_mut().unwrap().remove("promptSource");
        let shell = json!({"isSidechain":false,"type":"user","turnOrigin":"human",
            "message":{"role":"user","content":"<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>"}});
        for next in [slash, shell] {
            let timeline = after(&[typed(&ask(1)), end("Port 80."), next, end("Hello.")]);
            assert_eq!(course(&timeline, 1), is(Closed, "Port 80.", false));
        }
        // A command that only the client runs gets no answer.
        let local = json!({"isSidechain":false,"type":"user",
            "message":{"role":"user","content":"<command-name>/compact</command-name>"}});
        let timeline = after(&[typed(&ask(1)), end("Port 80."), local]);
        assert!(!timeline.turns.is_running());
        assert_eq!(course(&timeline, 1).0, Ended);
    }

    #[test]
    fn the_newest_record_names_the_mode() {
        let mode = |name: &str| json!({"type":"permission-mode","permissionMode":name});
        let mut timeline = after(&[mode("bypassPermissions")]);
        assert_eq!(timeline.turns.rights, Rights::Full);
        feed(&mut timeline, &[typed("Hello")]);
        assert_eq!(timeline.turns.rights, Rights::Limited("default".into()));
        feed(&mut timeline, &[mode("acceptEdits"), end("Hi.")]);
        assert_eq!(timeline.turns.rights, Rights::Limited("acceptEdits".into()));
    }

    #[test]
    fn a_subagent_does_not_count() {
        let mut timeline = after(&[typed(&ask(1))]);
        let mut full = typed(&ask(2));
        full["permissionMode"] = "bypassPermissions".into();
        let mut error = end("Broken.");
        error["isApiErrorMessage"] = true.into();
        for mut record in [
            full,
            end("Helper is done."),
            error,
            command("work"),
            interrupted("[Request interrupted by user]"),
            joined("prompt", "Hello".into()),
        ] {
            record["isSidechain"] = true.into();
            feed(&mut timeline, &[record]);
        }
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.rights, Rights::Limited("default".into()));
        assert!(timeline.turns.find(&TaskId::from_number(2)).is_none());
        feed(&mut timeline, &[end("Port 80.")]);
        assert_eq!(course(&timeline, 1), is(Ended, "Port 80.", false));
    }

    #[test]
    fn an_old_record_without_the_fields_changes_nothing() {
        let mut timeline = after(&[typed(&ask(1))]);
        for record in [
            json!({"type":"user","message":{"role":"user","content":"Hello"}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}),
            json!({"type":"user"}),
            json!({"type":"user","origin":{"kind":"task-notification"}}),
            json!({"type":"user","toolUseResult":"Error: made up","message":{"content":[]}}),
            json!({"type":"assistant","message":{"content":"Text"}}),
            json!({"type":"assistant","message":{"content":[{"type":"text"}],"stop_reason":null}}),
            json!({"type":"assistant"}),
            json!({"type":"attachment"}),
            json!({"type":"attachment","attachment":{"type":"queued_command","prompt":"Hello"}}),
            json!({"type":"queue-operation"}),
            json!({"type":"queue-operation","operation":"enqueue","content":"<task-notification>"}),
            json!({"type":"queue-operation","operation":"popAll"}),
            json!({"type":"permission-mode"}),
            json!({}),
            json!([]),
            json!("text"),
        ] {
            feed(&mut timeline, &[record]);
        }
        assert_eq!(course(&timeline, 1), is(Running, "", false));
        assert_eq!(timeline.turns.rights, Rights::Limited("default".into()));
    }
}
