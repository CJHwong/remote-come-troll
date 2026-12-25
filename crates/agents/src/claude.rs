//! Claude Code: how it writes a conversation to its transcript.
use crate::{
    Agent, file_name,
    question::Form,
    timeline::{MAX_QUEUED, Timeline, blocks, images, injected, join, str_at},
    tools,
};
use rc_troll_core::{
    l1_entities::{
        dialog::Dialog,
        failure::Failure,
        input_box::{Draft, View},
        rights::Rights,
    },
    l2_use_cases::boundaries::{AgentGateway, Answering, Readiness},
};
use serde_json::{Value, json};

const CLAUDE_INJECTED: &[&str] = &[
    "<local-command-caveat>",
    "<command-name>",
    "<local-command-stdout>",
    "<system-reminder>",
    "<user-prompt-submit-hook>",
    "<attachment>",
    "<task-notification>",
];

const FORM: Form = Form {
    foot: "esc to cancel",
    head: |line| line.trim().chars().count() > 9 && line.trim().chars().all(|c| c == '─'),
    own_answer: "Type something else",
    submit: Some("Submit answers"),
    place: |_| None,
};

pub(crate) struct Claude;
impl Agent for Claude {
    fn runtime(&self) -> &'static str {
        "claude"
    }
    fn record(&self, timeline: &mut Timeline, record: &Value, stop: i64) {
        self::record(timeline, record, stop);
    }
    fn runs_as(&self, command: &str) -> bool {
        let command = command.to_lowercase();
        file_name(&command) == "claude"
            || command.contains("/claude/versions/")
            || command.contains("/claude-code/")
    }
    fn is_activity(&self, record: &Value) -> bool {
        record["isSidechain"] != true
            && record["isMeta"] != true
            && matches!(str_at(record, "type"), "user" | "assistant")
    }
}
impl AgentGateway for Claude {
    fn name(&self) -> &'static str {
        "Claude"
    }
    fn dialog(&self, screen: &str) -> Option<Dialog> {
        FORM.read(screen)
    }
    fn answering(&self) -> Answering {
        Answering::OwnRow
    }
    fn refuses(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn refuses_paste(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn readiness(&self) -> Readiness {
        Readiness::LiveStatus
    }
    fn draft(&self, _view: &View) -> Draft {
        Draft::Unreadable
    }
    fn shown_rights(&self, _view: &View) -> Option<Rights> {
        None
    }
}

/// Claude Code wraps a queued mid-turn message in a `<pasted_content>` transport
/// element. The inner text is the user's message; the element is not content.
pub(crate) fn unwrap_pasted_content(text: &str) -> String {
    if !text.contains("<pasted_content") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(start) = rest.find("<pasted_content") {
        let Some(open_end) = rest[start..].find('>') else {
            break;
        };
        let open_end = start + open_end + 1;
        let Some(close_start) = rest[open_end..].find("</pasted_content") else {
            break;
        };
        let close_start = open_end + close_start;
        let Some(close_end) = rest[close_start..].find('>') else {
            break;
        };
        let close_end = close_start + close_end + 1;
        out.push_str(&rest[..start]);
        out.push_str(&rest[open_end..close_start]);
        rest = &rest[close_end..];
        changed = true;
    }
    if !changed {
        return text.to_owned();
    }
    out.push_str(rest);
    out.trim().to_owned()
}
/// Claude Code wraps a local shell command and its result in `<bash-*>` transport
/// elements. The wrapped text is the command or output; the elements are not text.
fn strip_bash_transport(text: &str) -> String {
    if !text.contains("<bash-") {
        return text.to_owned();
    }
    text.replace("<bash-input>", "")
        .replace("</bash-input>", "\n")
        .replace("<bash-stdout>", "")
        .replace("</bash-stdout>", "\n")
        .replace("<bash-stderr>", "")
        .replace("</bash-stderr>", "\n")
        .trim()
        .to_owned()
}
pub(crate) fn clean_user_text(text: &str) -> String {
    strip_bash_transport(&unwrap_pasted_content(text))
}
struct BashOutput {
    text: String,
    failed: bool,
}
fn bash_input(text: &str) -> Option<String> {
    let command = text
        .trim()
        .strip_prefix("<bash-input>")?
        .strip_suffix("</bash-input>")?
        .trim();
    (!command.is_empty()).then(|| command.to_owned())
}
fn bash_output(text: &str) -> Option<BashOutput> {
    let body = text.trim();
    if !body.starts_with("<bash-stdout>") && !body.starts_with("<bash-stderr>") {
        return None;
    }
    let mut out = String::new();
    let mut failed = false;
    for (open, close, error) in [
        ("<bash-stdout>", "</bash-stdout>", false),
        ("<bash-stderr>", "</bash-stderr>", true),
    ] {
        let Some(start) = body.find(open) else {
            continue;
        };
        let start = start + open.len();
        let Some(end) = body[start..].find(close) else {
            continue;
        };
        let value = body[start..start + end].trim();
        if value.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(value);
        failed |= error;
    }
    (!out.is_empty()).then_some(BashOutput { text: out, failed })
}
fn record(timeline: &mut Timeline, rec: &Value, stop: i64) {
    let ts = &rec["timestamp"];
    let content = &rec["message"]["content"];
    match str_at(rec, "type") {
        "ai-title" | "custom-title" => {
            if let Some(title) = ["aiTitle", "customTitle", "title"]
                .iter()
                .find_map(|k| rec[k].as_str().map(str::trim).filter(|s| !s.is_empty()))
            {
                timeline.title = title.into()
            }
        }
        "queue-operation" if rec["operation"] == "enqueue" => {
            let text = clean_user_text(str_at(rec, "content"));
            if let Some((id, status)) = tools::notification(&text) {
                let status = match status.to_lowercase().as_str() {
                    "completed" | "ok" | "success" => "ok",
                    "failed" | "error" => "error",
                    "stopped" => "stopped",
                    _ => return,
                };
                timeline.change_task(id, "status", status.into());
                return;
            }
            if !text.trim().is_empty() && !injected(&text, CLAUDE_INJECTED) {
                let seq = {
                    let message = timeline.emit("user", "text", &text, ts);
                    message["seq"].as_i64().unwrap_or(0)
                };
                if timeline.queued_total < MAX_QUEUED {
                    timeline
                        .queued
                        .entry(text.trim().into())
                        .or_default()
                        .push_back(seq);
                    timeline.queued_total += 1;
                }
            }
        }
        "attachment" => {
            let attachment = &rec["attachment"];
            if attachment["type"] != "queued_command" {
                return;
            }
            let prompt = &attachment["prompt"];
            let urls = images(prompt);
            if urls.is_empty() {
                return;
            }
            let text = clean_user_text(&join(prompt, &["text"]));
            if let Some(seq) = timeline.take_queued(&text) {
                if let Some(message) = timeline
                    .messages
                    .iter_mut()
                    .find(|message| message["seq"].as_i64() == Some(seq))
                {
                    message["images"] = json!(urls);
                    message["updatedAt"] = timeline.stamp.into();
                }
            } else if !injected(&text, CLAUDE_INJECTED) {
                let message = timeline.emit("user", "text", &text, ts);
                message["images"] = json!(urls);
            }
        }
        _ if rec["isSidechain"] == true => (),
        "assistant" => {
            if let Some(text) = content.as_str() {
                if !text.trim().is_empty() {
                    timeline.emit("assistant", "text", text, ts);
                }
                return;
            }
            let mut pending = Vec::new();
            for b in blocks(content) {
                if timeline.next >= stop {
                    return;
                }
                match str_at(b, "type") {
                    "text" if !str_at(b, "text").is_empty() => pending.push(str_at(b, "text")),
                    "tool_use" => {
                        if !pending.is_empty() {
                            timeline.emit("assistant", "text", &pending.join("\n\n"), ts);
                            pending.clear();
                            if timeline.next >= stop {
                                return;
                            }
                        }
                        timeline.tool(str_at(b, "id"), str_at(b, "name"), &b["input"], ts);
                    }
                    _ => (),
                }
            }
            if !pending.is_empty() {
                timeline.emit("assistant", "text", &pending.join("\n\n"), ts);
            }
        }
        "user" if rec["isMeta"] != true => user(timeline, rec, content, ts),
        _ => (),
    }
}
fn user(timeline: &mut Timeline, rec: &Value, content: &Value, ts: &Value) {
    let mut result = false;
    for b in blocks(content)
        .iter()
        .filter(|b| b["type"] == "tool_result")
    {
        result = true;
        let output = &b["content"];
        let text = output
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| join(output, &["text"]));
        timeline.finish(str_at(b, "tool_use_id"), b["is_error"] == true, &text);
    }
    if result || !rec["toolUseResult"].is_null() {
        return;
    }
    let raw = content
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| join(content, &["text"]));
    if let Some(command) = bash_input(&raw) {
        let seq = {
            let message = timeline.emit("user", "shell", &command, ts);
            message["seq"].as_i64().unwrap_or(0)
        };
        timeline.pending_bash = Some(seq);
        return;
    }
    if let Some(output) = bash_output(&raw)
        && let Some(seq) = timeline.pending_bash.take()
    {
        if let Some(message) = timeline
            .messages
            .iter_mut()
            .find(|message| message["seq"].as_i64() == Some(seq))
        {
            message["output"] = output.text.into();
            message["failed"] = output.failed.into();
            message["updatedAt"] = timeline.stamp.into();
        }
        return;
    }
    let text = clean_user_text(&raw);
    if let Some((id, status)) = tools::notification(&text) {
        let status = match status.to_lowercase().as_str() {
            "completed" | "ok" | "success" => "ok",
            "failed" | "error" => "error",
            "stopped" => "stopped",
            _ => return,
        };
        timeline.change_task(id, "status", status.into());
        return;
    }
    if timeline.take_queued(&text).is_none() {
        timeline.user_message(&text, content, ts, CLAUDE_INJECTED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code runs a command that arrives as a message, so the console refuses none.
    #[test]
    fn claude_takes_every_text_and_reports_its_status() {
        assert!(Claude.readiness() == Readiness::LiveStatus);
        assert!(Claude.answering() == Answering::OwnRow);
        for text in ["/new", "/rename x", "a\0"] {
            assert!(Claude.refuses(text).is_none(), "{text:?}");
            assert!(Claude.refuses_paste(text).is_none(), "{text:?}");
        }
    }
}
