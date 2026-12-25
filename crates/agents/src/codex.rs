//! Codex: how it writes a conversation to its transcript.
mod turns;

use crate::{
    Agent, file_name,
    question::Form,
    screen::{Screen, letters},
    timeline::{Timeline, blocks, join, str_at},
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
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

const CODEX_INJECTED: &[&str] = &[
    "<environment_context>",
    "<user_instructions>",
    "<permissions instructions>",
    "<INSTRUCTIONS>",
    "# AGENTS.md instructions",
    "## Skills",
];

static PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Question (\d+)/(\d+) \(").expect("static regex"));
static SLASH_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/[\w-]+(?:\s|$)").expect("static regex"));

fn place(text: &str) -> Option<(usize, usize)> {
    let found = PLACE.captures(text)?;
    Some((found[1].parse().ok()?, found[2].parse().ok()?))
}
const FORM: Form = Form {
    foot: "enter to submit",
    head: |line| PLACE.is_match(line),
    own_answer: "None of the above",
    submit: None,
    place,
};

fn is_slash_command(text: &str) -> bool {
    SLASH_COMMAND.is_match(text.trim_start())
}
/// `/rename` with a name on one line. It keeps the thread, unlike a command such as `/new`,
/// and with a name it opens no dialog, so the message path may send it to Codex.
fn is_rename(text: &str) -> bool {
    text.strip_prefix("/rename ")
        .is_some_and(|name| !name.trim().is_empty() && !name.contains(['\n', '\r']))
}

pub(crate) struct Codex;
impl Agent for Codex {
    fn runtime(&self) -> &'static str {
        "codex"
    }
    fn record(&self, timeline: &mut Timeline, record: &Value, _stop: i64) {
        // One Codex record holds one message, so a page never ends inside a record.
        turns::follow(timeline, record);
        self::record(timeline, record);
    }
    fn runs_as(&self, command: &str) -> bool {
        file_name(command) == "codex"
    }
    fn is_activity(&self, record: &Value) -> bool {
        matches!(
            (str_at(record, "type"), str_at(&record["payload"], "type")),
            (
                "event_msg",
                "user_message" | "task_complete" | "turn_aborted"
            ) | (
                "response_item",
                "function_call"
                    | "function_call_output"
                    | "custom_tool_call"
                    | "custom_tool_call_output"
            )
        )
    }
}
impl AgentGateway for Codex {
    fn name(&self) -> &'static str {
        "Codex"
    }
    fn dialog(&self, screen: &str) -> Option<Dialog> {
        FORM.read(screen)
    }
    fn answering(&self) -> Answering {
        Answering::Note
    }
    fn refuses(&self, text: &str) -> Option<Failure> {
        if text.contains('\0') {
            return Some(Failure::new(
                Kind::Invalid,
                "invalid_text",
                "Codex messages cannot contain a null character.",
            ));
        }
        (is_slash_command(text) && !is_rename(text)).then(|| {
            Failure::new(
                Kind::Conflict,
                "terminal_command",
                "Run slash commands in the Codex terminal, except /rename with a name.",
            )
        })
    }
    fn refuses_paste(&self, text: &str) -> Option<Failure> {
        is_slash_command(text).then(|| {
            Failure::new(
                Kind::Conflict,
                "terminal_command",
                "Run slash commands in the Codex terminal.",
            )
        })
    }
    /// The client only completes a file name. Its agent opens the file with a tool.
    fn opens_files(&self, _text: &str) -> bool {
        false
    }
    fn readiness(&self) -> Readiness {
        Readiness::ConfirmedThread
    }
    fn draft(&self, view: &View) -> Draft {
        let screen = Screen::read(view);
        let text = screen.as_ref().and_then(|s| s.input_box(['›', ' ']));
        let (Some(screen), Some(text)) = (&screen, text) else {
            return Draft::Unreadable;
        };
        let mut visible = text.iter().filter(|cell| !cell.is_blank()).peekable();
        if visible.peek().is_none() {
            return Draft::Unreadable;
        }
        if letters(text).trim_end() != HINT || !visible.all(|cell| cell.dim) {
            return Draft::Text;
        }
        // Codex draws the box some seconds before it reads a key. The status row comes last.
        if screen.is_at_start() && screen.below(2).contains(" \u{b7} ") {
            Draft::Empty
        } else {
            Draft::Unreadable
        }
    }
    fn shown_rights(&self, _view: &View) -> Option<Rights> {
        None
    }
}

/// What Codex shows in an empty input box.
const HINT: &str = "Ask Codex to do anything";

// Codex stores local paths in a separate pair of text blocks around each
// clipboard image. Only discard the pair when it wraps an actual image.
fn codex_user_text(content: &Value) -> String {
    let mut parts = blocks(content);
    let mut text = Vec::new();
    while let Some((block, tail)) = parts.split_first() {
        let body = str_at(block, "text");
        if let [image, close, rest @ ..] = tail
            && block["type"] == "input_text"
            && body.trim().starts_with("<image name=")
            && body.trim_end().ends_with('>')
            && !body.trim().contains('\n')
            && image["type"] == "input_image"
            && close["type"] == "input_text"
            && str_at(close, "text").trim() == "</image>"
        {
            parts = rest;
            continue;
        }
        if matches!(str_at(block, "type"), "input_text" | "text") && !body.trim().is_empty() {
            text.push(body);
        }
        parts = tail;
    }
    text.join("\n\n")
}
fn question_reply(text: &str) -> Option<String> {
    let body = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let replies = serde_json::from_str::<Vec<Value>>(body).ok()?;
    if replies.is_empty() {
        return None;
    }
    Some(
        replies
            .iter()
            .map(|r| {
                Some(format!(
                    "{}\n{}",
                    r["question"].as_str()?,
                    r["answer"].as_str()?
                ))
            })
            .collect::<Option<Vec<_>>>()?
            .join("\n\n"),
    )
}
fn record(timeline: &mut Timeline, rec: &Value) {
    if rec["type"] == "event_msg"
        && matches!(
            str_at(&rec["payload"], "type"),
            "turn_aborted" | "task_complete"
        )
    {
        timeline.question = None;
    }
    if rec["type"] != "response_item" {
        return;
    }
    let p = &rec["payload"];
    let ts = &rec["timestamp"];
    let content = &p["content"];
    match str_at(p, "type") {
        "message" if p["role"] == "user" => {
            let text = codex_user_text(content);
            timeline.user_message(
                &question_reply(&text).unwrap_or(text),
                content,
                ts,
                CODEX_INJECTED,
            );
        }
        "message" if p["role"] == "assistant" => {
            let text = join(content, &["output_text", "text"]);
            if !text.trim().is_empty() {
                timeline.emit("assistant", "text", &text, ts);
            }
        }
        "custom_tool_call" | "function_call" => {
            let id = p["call_id"].as_str().unwrap_or_else(|| str_at(p, "id"));
            timeline.tool(
                id,
                str_at(p, "name"),
                p.get("input").unwrap_or(&p["arguments"]),
                ts,
            );
            if p["status"] == "error" {
                timeline.finish(id, true, "")
            }
        }
        "custom_tool_call_output" | "function_call_output" => {
            let out = &p["output"];
            let text = out
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| join(out, &["text", "input_text"]));
            timeline.finish(
                str_at(p, "call_id"),
                p["is_error"] == true || p["status"] == "error",
                &text,
            );
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "\x1b[38;2;128;128;128m────────────────────";
    const EMPTY: &str = "\x1b[1m\x1b[39m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m      ";
    const STATUS: &str = "\x1b[39m  gpt-5 default\x1b[39m \u{b7} ~/work";
    fn draft(input: &str, column: usize, status: &str) -> Draft {
        let rows = ["• Done.", "", LINE, input, LINE, status];
        Codex.draft(&View {
            rows: rows.map(String::from).into(),
            cursor: (column, 3),
            scrolled: false,
        })
    }

    #[test]
    fn only_the_dim_hint_of_a_ready_codex_is_an_empty_box() {
        assert_eq!(draft(EMPTY, 2, STATUS), Draft::Empty);
        // The box shows before Codex reads a key.
        assert_eq!(draft(EMPTY, 2, ""), Draft::Unreadable);
        assert_eq!(draft(EMPTY, 3, STATUS), Draft::Unreadable);
        for text in [
            "half",
            "h",
            "寫到一半",
            "Ask Codex to do anything",
            "\x1b[2mAsk Codex to do\x1b[0m anything",
            "\x1b[2mAsk Codex to do anything else\x1b[0m",
        ] {
            let row = format!("\x1b[1m\x1b[39m›\x1b[0m {text}");
            assert_eq!(draft(&row, 2, STATUS), Draft::Text, "{text}");
        }
        // Spaces take the hint away, and nothing else shows what they are.
        for other in ["\x1b[1m›\x1b[0m    ", "›", "", "  1. Yes", "❯\u{a0}"] {
            assert_eq!(draft(other, 2, STATUS), Draft::Unreadable, "{other:?}");
        }
    }

    #[test]
    fn codex_names_no_mode_on_its_screen() {
        let view = View {
            rows: vec![
                LINE.into(),
                EMPTY.into(),
                LINE.into(),
                "plan mode on".into(),
            ],
            cursor: (2, 1),
            scrolled: false,
        };
        assert_eq!(Codex.shown_rights(&view), None);
    }

    #[test]
    fn slash_commands_are_not_file_paths() {
        assert!(is_slash_command("  /status\n"));
        assert!(is_slash_command("/test-plugin arg"));
        assert!(!is_slash_command("/status.html"));
        assert!(!is_slash_command("/ slash"));
        // Codex may get a rename with a name, and no other command behind it.
        assert!(is_rename("/rename Fix the /new page"));
        for text in [
            "/rename",
            "/rename  ",
            "/renamed x",
            "/new",
            "/rename a\n/new",
            " /rename a",
        ] {
            assert!(!is_rename(text), "{text:?}");
        }
    }

    /// A command could move the message to another thread, and a digit would send "None of
    /// the above" before the note is written.
    #[test]
    fn codex_gets_only_messages_for_a_confirmed_thread() {
        assert!(Codex.readiness() == Readiness::ConfirmedThread);
        assert!(Codex.answering() == Answering::Note);
        let refused = |text| Codex.refuses(text).map(|reason| reason.code);
        assert_eq!(refused("/new"), Some("terminal_command"));
        assert_eq!(refused("a\0"), Some("invalid_text"));
        assert_eq!(refused("/rename x"), None);
        assert_eq!(refused("see /new"), None);
        let refused_paste = |text| Codex.refuses_paste(text).map(|reason| reason.code);
        assert_eq!(refused_paste("/new"), Some("terminal_command"));
        assert_eq!(refused_paste("see /new"), None);
    }
}
