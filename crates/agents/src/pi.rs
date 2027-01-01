//! Pi: how it writes a conversation to its session file.
mod screen;
mod turns;

use crate::{
    Agent,
    commands::{gives_name, is_slash_command},
    file_name,
    screen::Screen,
    timeline::{Call, Timeline, join, str_at},
};
use rc_troll_core::{
    l1_entities::{
        dialog::Dialog,
        failure::{Failure, Kind},
        input_box::{Draft, View},
        rights::Rights,
    },
    l2_use_cases::boundaries::{AgentGateway, Answering, Readiness},
};
use regex::{Captures, Regex};
use serde_json::Value;
use std::sync::LazyLock;

/// The path of a picture that the console stored for its message.
static PICTURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\S*/images/paste-[A-Za-z0-9]{20}\.(?:png|jpg)\n?").expect("static regex")
});
/// Pi puts the text of a skill into the message. A person typed only its name.
static SKILL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)^<skill name="([^"]+)" location="[^"]*">\n.*?\n</skill>(?:\n\n(.+))?$"#)
        .expect("static regex")
});

pub(crate) struct Pi;
impl Agent for Pi {
    fn runtime(&self) -> &'static str {
        "pi"
    }
    fn editor_file(&self) -> &'static str {
        "/pi-editor-"
    }
    fn runs_as(&self, command: &str) -> bool {
        file_name(command) == "pi"
    }
    /// `pi --session-id` takes any name.
    fn takes_id(&self, id: &str) -> bool {
        !id.is_empty()
    }
    fn holds_one_session(&self) -> bool {
        true
    }
    fn first_rights(&self) -> Rights {
        PERMISSIONS
    }
    fn is_activity(&self, record: &Value) -> bool {
        let roles = ["user", "assistant", "toolResult", "bashExecution"];
        record["type"] == "message" && roles.contains(&str_at(&record["message"], "role"))
    }
    fn record(&self, timeline: &mut Timeline, record: &Value, stop: i64) {
        turns::follow(timeline, record);
        self::record(timeline, record, stop);
    }
}
impl AgentGateway for Pi {
    fn name(&self) -> &'static str {
        "Pi"
    }
    fn dialog(&self, _screen: &str) -> Option<Dialog> {
        None
    }
    fn answering(&self) -> Answering {
        Answering::OwnRow
    }
    fn refuses(&self, text: &str) -> Option<Failure> {
        if text.contains('\0') {
            return Some(Failure::new(
                Kind::Invalid,
                "invalid_text",
                "Pi messages cannot contain a null character.",
            ));
        }
        (is_command(text) && !gives_name(text, "/name")).then(|| {
            command(
                "Run slash commands in the Pi terminal, except /name with a name and /skill:NAME.",
            )
        })
    }
    fn refuses_paste(&self, text: &str) -> Option<Failure> {
        is_command(text).then(|| command("Run slash commands in the Pi terminal."))
    }
    /// The path of a picture goes into the message as plain text.
    fn after_image(&self) -> &'static str {
        "\n"
    }
    /// The client only completes a file name. Its agent opens the file with a tool.
    fn opens_files(&self, _text: &str) -> bool {
        false
    }
    fn readiness(&self) -> Readiness {
        Readiness::ConfirmedThread
    }
    fn draft(&self, view: &View) -> Draft {
        screen::draft(&Screen::of(view))
    }
    /// An extension of the user can hide every event of a dialog, so only the screen tells it.
    fn shows_menu(&self, view: &View) -> bool {
        screen::shows_menu(&Screen::of(view))
    }
    fn shown_rights(&self, _view: &View) -> Option<Rights> {
        Some(PERMISSIONS)
    }
}
/// When two extensions have the same command, Pi names them `/review:1` and `/review:2`. The
/// text `/skill:NAME` is a message with the words of the skill.
fn is_command(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or_default();
    let numbered = first.split_once(':').map(|(name, _)| name);
    is_slash_command(text)
        || numbered.is_some_and(|name| name != "/skill" && is_slash_command(name))
}
/// Pi asks for no permission.
const PERMISSIONS: Rights = Rights::Full;

/// The rows come in the order of the file. A branch that a person left stays visible.
fn record(timeline: &mut Timeline, record: &Value, stop: i64) {
    let (message, ts) = (&record["message"], &record["timestamp"]);
    match (str_at(record, "type"), str_at(message, "role")) {
        ("message", "user") => {
            let content = &message["content"];
            timeline.user_message(&typed(&words(content)), content, ts, &[]);
        }
        ("message", "assistant") => said(timeline, message, ts, stop),
        ("message", "toolResult") => timeline.finish(
            str_at(message, "toolCallId"),
            message["isError"] == true,
            &words(&message["content"]),
        ),
        ("message", "bashExecution") => shell(timeline, message, ts),
        ("compaction", _) => {
            let summary = str_at(record, "summary");
            timeline.emit("user", "compact", &format!("{COMPACTED}\n\n{summary}"), ts);
        }
        _ => (),
    }
}
/// What Pi tells its model before the summary. Claude Code writes such a line itself.
const COMPACTED: &str =
    "The conversation history before this point was compacted into the following summary:";

fn words(content: &Value) -> String {
    match content.as_str() {
        Some(text) => text.to_owned(),
        None => join(content, &["text"]),
    }
}

/// The message as the person typed it. A picture has the same mark as in the other clients.
fn typed(text: &str) -> String {
    let mut number = 0;
    let text = &*PICTURE.replace_all(text, |_: &Captures| {
        number += 1;
        format!("[Image #{number}] ")
    });
    let Some(skill) = SKILL.captures(text) else {
        return text.to_owned();
    };
    match skill.get(2) {
        Some(rest) => format!("/skill:{} {}", &skill[1], rest.as_str()),
        None => format!("/skill:{}", &skill[1]),
    }
}

fn said(timeline: &mut Timeline, message: &Value, ts: &Value, stop: i64) {
    timeline.said(&message["content"], ts, stop, |block| {
        (block["type"] == "toolCall").then(|| Call {
            id: str_at(block, "id"),
            name: str_at(block, "name"),
            input: &block["arguments"],
        })
    });
    // Without this line a turn that the model broke would end in silence.
    let error = str_at(message, "errorMessage");
    if end(message) == "error" && !error.is_empty() && timeline.next < stop {
        timeline.emit("assistant", "text", &format!("Error: {error}"), ts);
    }
}

/// Why a reply ended. Escape during a tool is an error in version 0.84, with the words of Node.
fn end(message: &Value) -> &str {
    match str_at(message, "stopReason") {
        "error" if message["errorMessage"] == "This operation was aborted" => "aborted",
        reason => reason,
    }
}

/// A command that a person ran with `!`.
fn shell(timeline: &mut Timeline, message: &Value, ts: &Value) {
    let failed =
        message["cancelled"] == true || message["exitCode"].as_i64().is_some_and(|code| code != 0);
    let output = str_at(message, "output").trim();
    let shown = timeline.emit("user", "shell", str_at(message, "command"), ts);
    if !output.is_empty() || failed {
        shown["output"] = output.into();
        shown["failed"] = failed.into();
    }
}

fn command(message: &str) -> Failure {
    Failure::new(Kind::Conflict, "terminal_command", message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::find;
    use serde_json::json;

    #[test]
    fn a_command_of_the_client_is_no_message() {
        assert!(Pi.readiness() == Readiness::ConfirmedThread);
        let refused = |text| Pi.refuses(text).map(|reason| reason.code);
        for text in [
            "/new",
            " /model",
            "/name",
            "/name a\n/new",
            "/help me",
            "/review:1",
            " /review:2 the page",
        ] {
            assert_eq!(refused(text), Some("terminal_command"), "{text:?}");
        }
        assert_eq!(refused("a\0"), Some("invalid_text"));
        // A person who types `!ls` wants the shell, as in the other clients.
        for text in [
            "/name Fix login",
            "/skill:review",
            "/skill:review it",
            "!ls",
            "/etc/hosts",
            "/etc/hosts:3 is wrong",
            "see: /new",
        ] {
            assert_eq!(refused(text), None, "{text:?}");
        }
        let refused_paste = |text| Pi.refuses_paste(text).map(|reason| reason.code);
        assert_eq!(refused_paste("/name x"), Some("terminal_command"));
        assert_eq!(refused_paste("/review:1"), Some("terminal_command"));
        assert_eq!(refused_paste("see /new"), None);
        assert!(!Pi.opens_files("Look at @notes.txt"));
    }

    fn row(message: Value) -> Value {
        json!({"type":"message","id":"a1","parentId":null,"timestamp":"t","message":message})
    }
    fn user(text: &str) -> Value {
        row(json!({"role":"user","content":[{"type":"text","text":text}]}))
    }
    fn after(rows: &[Value]) -> Timeline {
        let mut timeline = Timeline::new(find("pi").unwrap(), String::new());
        for row in rows {
            timeline.feed(format!("{row}\n").as_bytes(), 0);
        }
        timeline
    }
    fn texts(timeline: &Timeline) -> Vec<(&str, &str, &str)> {
        let messages = timeline.messages.iter();
        messages
            .map(|m| (str_at(m, "role"), str_at(m, "kind"), str_at(m, "text")))
            .collect()
    }

    #[test]
    fn a_reply_shows_its_texts_and_its_tools_in_order() {
        let timeline = after(&[
            user("Which port?"),
            row(json!({"role":"assistant","stopReason":"toolUse","content":[
                {"type":"thinking","thinking":"Hm"},{"type":"text","text":"I look."},
                {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"cat port"}},
                {"type":"toolCall","id":"c2","name":"read","arguments":{"path":"none.txt"}}]})),
            row(
                json!({"role":"toolResult","toolCallId":"c1","toolName":"bash","isError":false,
                "content":[{"type":"text","text":"80\n"}]}),
            ),
            row(
                json!({"role":"toolResult","toolCallId":"c2","toolName":"read","isError":true,
                "content":[{"type":"text","text":"No such file"}]}),
            ),
            row(
                json!({"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"Port 80."}]}),
            ),
        ]);
        assert_eq!(
            texts(&timeline),
            [
                ("user", "text", "Which port?"),
                ("assistant", "text", "I look."),
                ("assistant", "tool", ""),
                ("assistant", "tool", ""),
                ("assistant", "text", "Port 80."),
            ]
        );
        let tool = |at: usize| &timeline.messages[at]["tool"];
        assert_eq!(
            (&tool(2)["status"], &tool(2)["output"]),
            (&json!("ok"), &json!("80\n"))
        );
        assert_eq!(
            (&tool(3)["status"], &tool(3)["summary"]),
            (&json!("error"), &json!("none.txt"))
        );
    }

    #[test]
    fn each_tool_of_pi_has_a_name_and_a_line() {
        for (name, input, label, line) in [
            (
                "bash",
                json!({"timeout":5,"command":"ls -l"}),
                "Shell",
                "ls -l",
            ),
            ("read", json!({"offset":3,"path":"a.txt"}), "Read", "a.txt"),
            (
                "write",
                json!({"content":"words","path":"a.txt"}),
                "Edit",
                "a.txt",
            ),
            (
                "edit",
                json!({"edits":[{"oldText":"a","newText":"b"}],"path":"a.txt"}),
                "Edit",
                "a.txt",
            ),
            (
                "grep",
                json!({"glob":"*.rs","path":"src","pattern":"port"}),
                "Search",
                "port",
            ),
            (
                "find",
                json!({"path":"src","pattern":"*.rs"}),
                "Search",
                "*.rs",
            ),
            ("ls", json!({"path":"src"}), "Search", "src"),
            ("ls", json!({"limit":5}), "Search", "."),
            ("made_up", json!({"what":"words"}), "made_up", "words"),
        ] {
            let call = json!({"type":"toolCall","id":"c","name":name,"arguments":input});
            let timeline = after(&[row(json!({"role":"assistant","content":[call]}))]);
            let tool = &timeline.messages[0]["tool"];
            assert_eq!(
                (str_at(tool, "label"), str_at(tool, "summary")),
                (label, line),
                "{name}"
            );
        }
    }

    #[test]
    fn a_skill_shows_as_the_person_typed_it() {
        let skill = |rest: &str| {
            format!(
                "<skill name=\"review\" location=\"/s/SKILL.md\">\nRead it.\n\nAll.\n</skill>{rest}"
            )
        };
        for (text, shown) in [
            (skill(""), "/skill:review"),
            (skill("\n\nthe page\nnow"), "/skill:review the page\nnow"),
            (
                "See <skill name=\"a\"> here".into(),
                "See <skill name=\"a\"> here",
            ),
        ] {
            assert_eq!(texts(&after(&[user(&text)])), [("user", "text", shown)]);
        }
    }

    /// Pi gets the picture as a path, because it takes no picture from a paste.
    #[test]
    fn a_picture_from_the_console_shows_as_a_mark() {
        let path = |letter: &str| {
            let name = letter.repeat(20);
            format!("/home/me/.local/state/rc-troll/images/paste-{name}.png")
        };
        let text = ["See", &path("a"), &path("B"), "What is on them?"].join(Pi.after_image());
        let shown = "See\n[Image #1] [Image #2] What is on them?";
        assert_eq!(texts(&after(&[user(&text)])), [("user", "text", shown)]);
        let other = "Look at /work/images/paste-1.png";
        assert_eq!(texts(&after(&[user(other)])), [("user", "text", other)]);
    }

    #[test]
    fn a_command_with_a_bang_shows_its_output() {
        let run = |code: Value, output: &str, cancelled: bool| {
            let timeline = after(&[row(
                json!({"role":"bashExecution","command":"ls","output":output,
                "exitCode":code,"cancelled":cancelled,"truncated":false,"excludeFromContext":true}),
            )]);
            assert_eq!(texts(&timeline), [("user", "shell", "ls")]);
            let message = &timeline.messages[0];
            (message["output"].clone(), message["failed"].clone())
        };
        assert_eq!(
            run(json!(0), "a\nb\n", false),
            (json!("a\nb"), json!(false))
        );
        assert_eq!(run(json!(2), "no", false), (json!("no"), json!(true)));
        assert_eq!(run(Value::Null, "", true), (json!(""), json!(true)));
        assert_eq!(run(json!(0), "", false), (Value::Null, Value::Null));
    }

    #[test]
    fn an_image_and_an_error_and_a_summary_show() {
        let picture = json!([{"type":"text","text":"See"},{"type":"image","data":"QUJD","mimeType":"image/png"}]);
        let timeline = after(&[
            row(json!({"role":"user","content":picture})),
            row(
                json!({"role":"assistant","content":[],"stopReason":"error","errorMessage":"529 busy"}),
            ),
            row(
                json!({"role":"assistant","content":[],"stopReason":"aborted","errorMessage":"Operation aborted"}),
            ),
            row(
                json!({"role":"assistant","content":[],"stopReason":"error","errorMessage":"This operation was aborted"}),
            ),
            json!({"type":"compaction","timestamp":"t","summary":"They talked."}),
        ]);
        assert_eq!(
            timeline.messages[0]["images"],
            json!(["data:image/png;base64,QUJD"])
        );
        let shown = texts(&timeline);
        assert_eq!(shown[1], ("assistant", "text", "Error: 529 busy"));
        assert_eq!(shown.len(), 3);
        assert!(shown[2].2.ends_with("summary:\n\nThey talked."));
        assert_eq!((shown[2].0, shown[2].1), ("user", "compact"));
    }

    #[test]
    fn rows_that_nobody_said_show_nothing() {
        let hidden = [
            json!({"type":"session","version":3,"id":"made-up","cwd":"/work"}),
            json!({"type":"model_change","modelId":"made-up"}),
            json!({"type":"thinking_level_change","thinkingLevel":"off"}),
            json!({"type":"session_info","name":"Fix login"}),
            json!({"type":"context_edit","targetId":"a1","replacement":null}),
            json!({"type":"new","message":{"role":"user","content":"words"}}),
            row(json!({"role":"system","content":"Be kind."})),
            row(json!({"role":"new","content":"words"})),
            row(json!({"role":"user"})),
            row(json!({"role":"assistant"})),
            row(json!({"role":"toolResult"})),
            row(Value::Null),
            json!({}),
            json!([]),
        ];
        assert!(after(&hidden).messages.is_empty());
        for row in &hidden[..8] {
            assert!(!Pi.is_activity(row), "{row}");
        }
        for role in ["user", "assistant", "toolResult", "bashExecution"] {
            assert!(Pi.is_activity(&row(json!({"role":role}))), "{role}");
        }
    }

    /// A page of older messages can end inside one row.
    #[test]
    fn a_page_can_end_between_two_messages_of_a_row() {
        let reply = row(
            json!({"role":"assistant","stopReason":"error","errorMessage":"no","content":[
            {"type":"text","text":"One"},{"type":"toolCall","id":"c","name":"ls","arguments":{}},
            {"type":"text","text":"Two"}]}),
        );
        for stop in 1..=5 {
            let mut timeline = Timeline::new(find("pi").unwrap(), String::new());
            record(&mut timeline, &reply, stop);
            assert_eq!(timeline.messages.len() as i64, stop - 1);
        }
    }

    #[test]
    fn pi_asks_for_no_permission() {
        let view = View {
            rows: vec![],
            cursor: (0, 0),
            scrolled: true,
        };
        assert_eq!(Pi.shown_rights(&view), Some(Rights::Full));
    }
}
