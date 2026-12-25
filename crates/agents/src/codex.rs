//! Codex: how it writes a conversation to its transcript.
use crate::{
    Agent,
    timeline::{Timeline, blocks, join, str_at},
};
use serde_json::Value;

const CODEX_INJECTED: &[&str] = &[
    "<environment_context>",
    "<user_instructions>",
    "<permissions instructions>",
    "<INSTRUCTIONS>",
    "# AGENTS.md instructions",
    "## Skills",
];

pub(crate) struct Codex;
impl Agent for Codex {
    fn runtime(&self) -> &'static str {
        "codex"
    }
    fn record(&self, timeline: &mut Timeline, record: &Value, _stop: i64) {
        // One Codex record holds one message, so a page never ends inside a record.
        self::record(timeline, record);
    }
}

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
