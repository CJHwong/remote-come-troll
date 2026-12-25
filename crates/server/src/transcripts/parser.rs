use super::tools;
use crate::question::{public, read_open};
use rc_troll_core::l1_entities::question::Open;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_MESSAGES: usize = 800;
/// The largest record the parser hands to serde_json, complete or waiting
/// for its newline. One Claude record with a 5 MB image is about 7 MB of
/// base64, so real records fit. A larger one is skipped whole.
pub const MAX_RECORD: usize = 8 * 1024 * 1024;
/// A rough per-message cost for the JSON fields beside text and images.
const MESSAGE_OVERHEAD: usize = 256;
/// Bounds the sparse page index; older pages beyond this are no longer
/// addressable but the live window still works.
const MAX_OFFSETS: usize = 50_000;
const MAX_PENDING: usize = 2_048;
const MAX_TASKS: usize = 1_024;
const MAX_QUEUED: usize = 1_024;
const MAX_TEXT: usize = 1_048_576;
const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const CLAUDE_INJECTED: &[&str] = &[
    "<local-command-caveat>",
    "<command-name>",
    "<local-command-stdout>",
    "<system-reminder>",
    "<user-prompt-submit-hook>",
    "<attachment>",
    "<task-notification>",
];
const CODEX_INJECTED: &[&str] = &[
    "<environment_context>",
    "<user_instructions>",
    "<permissions instructions>",
    "<INSTRUCTIONS>",
    "# AGENTS.md instructions",
    "## Skills",
];
fn str_at<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or("")
}
fn blocks(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn join(value: &Value, kinds: &[&str]) -> String {
    blocks(value)
        .iter()
        .filter(|b| kinds.contains(&str_at(b, "type")))
        .filter_map(|b| b["text"].as_str())
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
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
fn images(value: &Value) -> Vec<String> {
    let mut total = 0;
    blocks(value)
        .iter()
        .filter_map(|b| {
            let (media, data) = match str_at(b, "type") {
                "input_image" => {
                    let (header, data) = str_at(b, "image_url")
                        .strip_prefix("data:")?
                        .split_once(',')?;
                    (header.split(';').next()?, data)
                }
                "image" if b["source"]["type"] == "base64" => (
                    str_at(&b["source"], "media_type"),
                    str_at(&b["source"], "data"),
                ),
                _ => return None,
            };
            (matches!(
                media,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ) && !data.is_empty()
                && data.len() <= 5_000_000 * 4 / 3 + 4)
                .then(|| format!("data:{media};base64,{data}"))
        })
        .filter_map(|image| {
            total += image.len();
            (total <= MAX_IMAGE_BYTES).then_some(image)
        })
        .take(MAX_IMAGES)
        .collect()
}
fn bounded(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
fn injected(text: &str, prefixes: &[&str]) -> bool {
    let body = text.trim_start();
    prefixes.iter().any(|prefix| body.starts_with(prefix))
}
/// Claude Code wraps a queued mid-turn message in a `<pasted_content>` transport
/// element. The inner text is the user's message; the element is not content.
fn unwrap_pasted_content(text: &str) -> String {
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
fn clean_user_text(text: &str) -> String {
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
/// Tool values copy fields from untrusted input, so count every string.
fn string_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.iter().map(string_bytes).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, item)| key.len() + string_bytes(item))
            .sum(),
        _ => 0,
    }
}
fn message_bytes(message: &Value) -> usize {
    string_bytes(message) + MESSAGE_OVERHEAD
}
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone, Copy)]
pub struct Boundary {
    pub offset: u64,
    pub end: u64,
    pub ordinal: usize,
}
pub struct Timeline {
    codex: bool,
    pub title: String,
    pub next: i64,
    pub messages: VecDeque<Value>,
    pub offsets: HashMap<i64, Boundary>,
    offset_order: VecDeque<i64>,
    pub partial: Vec<u8>,
    /// Set while the reader is inside a record larger than `MAX_RECORD`. The
    /// bytes up to the next newline are its tail, never a record of their own.
    pub skipping: bool,
    pending: HashMap<String, (i64, Value)>,
    tasks: HashMap<String, (i64, Value)>,
    /// One queue per identical text. A mid-turn duplicate is a second
    /// occurrence, not the same message seen twice.
    queued: HashMap<String, VecDeque<i64>>,
    queued_total: usize,
    pending_bash: Option<i64>,
    /// The question the agent waits on. Its result, or a new message, closes it.
    pub question: Option<Open>,
    stamp: i64,
}
impl Timeline {
    pub fn new(codex: bool, title: String) -> Self {
        Self {
            codex,
            title,
            next: 1,
            messages: Default::default(),
            offsets: Default::default(),
            offset_order: Default::default(),
            partial: Vec::new(),
            skipping: false,
            pending: Default::default(),
            tasks: Default::default(),
            queued: Default::default(),
            queued_total: 0,
            pending_bash: None,
            question: None,
            stamp: 0,
        }
    }
    fn remember_offset(&mut self, seq: i64, boundary: Boundary) {
        self.offsets.insert(seq, boundary);
        self.offset_order.push_back(seq);
        while self.offset_order.len() > MAX_OFFSETS {
            if let Some(old) = self.offset_order.pop_front() {
                self.offsets.remove(&old);
            }
        }
    }
    fn take_queued(&mut self, text: &str) -> Option<i64> {
        let text = text.trim();
        let (seq, empty) = {
            let queue = self.queued.get_mut(text)?;
            let seq = queue.pop_front()?;
            (seq, queue.is_empty())
        };
        self.queued_total = self.queued_total.saturating_sub(1);
        if empty {
            self.queued.remove(text);
        }
        Some(seq)
    }
    pub fn feed(&mut self, data: &[u8], start: u64) {
        self.feed_until(data, start, None);
    }
    /// A single Claude record can contain several visible messages. Stop at
    /// the selected message inside the boundary record when paging backward.
    pub fn feed_until(&mut self, data: &[u8], start: u64, boundary: Option<Boundary>) {
        self.stamp = now_ms();
        let Some((mut bytes, mut position)) = self.skip_tail(data, start) else {
            return;
        };
        while let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
            let line = &bytes[..pos];
            let size = self.partial.len() + line.len() + 1;
            if let Some(rec) = self.complete_record(line) {
                let before = self.next;
                if self.codex {
                    self.codex_record(&rec);
                } else {
                    let stop = boundary
                        .filter(|b| b.offset == position)
                        .map_or(i64::MAX, |b| before + b.ordinal as i64);
                    self.claude_record(&rec, stop);
                }
                for seq in before..self.next {
                    self.remember_offset(
                        seq,
                        Boundary {
                            offset: position,
                            end: position + size as u64,
                            ordinal: (seq - before) as usize,
                        },
                    );
                }
            }
            position += size as u64;
            bytes = &bytes[pos + 1..];
        }
        if self.partial.len().saturating_add(bytes.len()) > MAX_RECORD {
            // The record is too large to parse. Drop what is held and skip the
            // rest of it, so its tail is not read as a record.
            // Release the allocation too: no newline may follow for a long time.
            self.partial = Vec::new();
            self.skipping = true;
        } else {
            self.partial.extend_from_slice(bytes);
        }
    }
    /// While skipping, drop bytes through the next newline. Returns the bytes
    /// left to parse and the file offset where they start, or `None` when the
    /// whole chunk belongs to the skipped record.
    fn skip_tail<'a>(&mut self, data: &'a [u8], start: u64) -> Option<(&'a [u8], u64)> {
        if !self.skipping {
            return Some((data, start.saturating_sub(self.partial.len() as u64)));
        }
        let end = data.iter().position(|b| *b == b'\n')?;
        self.skipping = false;
        Some((&data[end + 1..], start + end as u64 + 1))
    }
    /// Join a line with any held partial bytes and parse it, unless the record
    /// is larger than `MAX_RECORD`.
    fn complete_record(&mut self, line: &[u8]) -> Option<Value> {
        let held = std::mem::take(&mut self.partial);
        if held.len() + line.len() > MAX_RECORD {
            return None;
        }
        if held.is_empty() {
            return serde_json::from_slice(line).ok();
        }
        let mut record = held;
        record.extend_from_slice(line);
        serde_json::from_slice(&record).ok()
    }
    /// An estimate of the memory the cached messages and held bytes use.
    pub fn bytes(&self) -> usize {
        let messages: usize = self.messages.iter().map(message_bytes).sum();
        messages + self.partial.capacity()
    }
    /// Drop the oldest messages until the estimate fits. They stay reachable
    /// through `earlier()`, because their offsets are kept.
    pub fn trim_to(&mut self, limit: usize) {
        let mut total = self.bytes();
        while total > limit && self.messages.len() > 1 {
            if let Some(old) = self.messages.pop_front() {
                total = total.saturating_sub(message_bytes(&old));
            }
        }
    }
    fn emit(&mut self, role: &str, kind: &str, text: &str, ts: &Value) -> &mut Value {
        let seq = self.next;
        self.next += 1;
        if self.messages.len() == MAX_MESSAGES {
            self.messages.pop_front();
        }
        let text = bounded(text);
        self.messages.push_back(json!({"seq":seq,"role":role,"kind":kind,"text":text,"ts":ts.as_str(),"updatedAt":self.stamp}));
        self.messages.back_mut().expect("just appended")
    }
    fn tool(&mut self, id: &str, name: &str, input: &Value, ts: &Value) {
        if let Some(open) = read_open(id, name, input) {
            self.question = Some(open);
        }
        let value = tools::make(id, if name.is_empty() { "tool" } else { name }, input);
        let seq = self.next;
        self.emit("assistant", "tool", "", ts)["tool"] = value.clone();
        if !id.is_empty() {
            if self.pending.len() >= MAX_PENDING {
                // A transcript with thousands of unpaired calls is malformed;
                // keep the newest and stop growing.
                self.pending.clear();
            }
            self.pending.insert(id.into(), (seq, value));
        }
    }
    fn publish_tool(&mut self, seq: i64, value: &Value) {
        let Some(first) = self.messages.front().and_then(|v| v["seq"].as_i64()) else {
            return;
        };
        if let Some(message) = usize::try_from(seq - first)
            .ok()
            .and_then(|i| self.messages.get_mut(i))
        {
            message["tool"] = value.clone();
            message["updatedAt"] = self.stamp.into();
        }
    }
    fn change_task(&mut self, id: &str, key: &str, value: Value) {
        if let Some((seq, tool)) = self.tasks.get_mut(id) {
            tool[key] = value;
            let (seq, tool) = (*seq, tool.clone());
            self.publish_tool(seq, &tool);
        }
    }
    fn finish(&mut self, id: &str, failed: bool, text: &str) {
        self.question.take_if(|open| open.id == id);
        let Some((seq, mut tool)) = self.pending.remove(id) else {
            return;
        };
        if tool["kind"] == "shell" && !text.is_empty() {
            tool["output"] = json!(text.chars().take(20_000).collect::<String>());
        }
        if tool["kind"] == "agent"
            && let Some((task, path)) = tools::agent_launch(text)
        {
            tool["taskId"] = task.into();
            if let Some(path) = path {
                tool["outputPath"] = path.into();
            }
            tool["status"] = "running".into();
            self.tasks.insert(task.into(), (seq, tool.clone()));
            self.publish_tool(seq, &tool);
            return;
        }
        if let Some(stop) = tool["stopTaskId"].as_str() {
            self.change_task(stop, "status", "stopped".into());
        }
        let mut task_id = None;
        if let Some(cell) = tools::cell(text)
            && tool["kind"] == "shell"
            && tool["sessionId"].is_null()
        {
            task_id = Some(format!("cell-{cell}"));
            tool["background"] = true.into();
            tool["cellId"] = cell.into();
        } else if tool["background"] == true
            && let Some((id, path)) = tools::background(text)
        {
            task_id = Some(id.into());
            tool["outputPath"] = path.into();
        }
        if let Some(task) = task_id {
            tool["taskId"] = task.clone().into();
            tool["status"] = "running".into();
            if self.tasks.len() >= MAX_TASKS {
                self.tasks.clear();
            }
            self.tasks.insert(task, (seq, tool.clone()));
        } else {
            if let Some(cell) = tool["cellId"].as_str()
                && let Some(session) = tools::session(text)
            {
                self.change_task(&format!("cell-{cell}"), "sessionId", session.into());
                tool["sessionId"] = session.into();
            }
            if let Some(session) = tool["sessionId"].as_i64()
                && let Some(exit) = tools::exit_code(text)
                && let Some((id, _)) = self
                    .tasks
                    .iter()
                    .find(|(_, (_, t))| t["sessionId"].as_i64() == Some(session))
            {
                self.change_task(
                    &id.to_owned(),
                    "status",
                    if exit == 0 { "ok" } else { "error" }.into(),
                );
            }
            tool["status"] = if failed { "error" } else { "ok" }.into();
        }
        self.publish_tool(seq, &tool);
    }
    fn claude_record(&mut self, rec: &Value, stop: i64) {
        let ts = &rec["timestamp"];
        let content = &rec["message"]["content"];
        match str_at(rec, "type") {
            "ai-title" | "custom-title" => {
                if let Some(title) = ["aiTitle", "customTitle", "title"]
                    .iter()
                    .find_map(|k| rec[k].as_str().map(str::trim).filter(|s| !s.is_empty()))
                {
                    self.title = title.into()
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
                    self.change_task(id, "status", status.into());
                    return;
                }
                if !text.trim().is_empty() && !injected(&text, CLAUDE_INJECTED) {
                    let seq = {
                        let message = self.emit("user", "text", &text, ts);
                        message["seq"].as_i64().unwrap_or(0)
                    };
                    if self.queued_total < MAX_QUEUED {
                        self.queued
                            .entry(text.trim().into())
                            .or_default()
                            .push_back(seq);
                        self.queued_total += 1;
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
                if let Some(seq) = self.take_queued(&text) {
                    if let Some(message) = self
                        .messages
                        .iter_mut()
                        .find(|message| message["seq"].as_i64() == Some(seq))
                    {
                        message["images"] = json!(urls);
                        message["updatedAt"] = self.stamp.into();
                    }
                } else if !injected(&text, CLAUDE_INJECTED) {
                    let message = self.emit("user", "text", &text, ts);
                    message["images"] = json!(urls);
                }
            }
            _ if rec["isSidechain"] == true => (),
            "assistant" => {
                if let Some(text) = content.as_str() {
                    if !text.trim().is_empty() {
                        self.emit("assistant", "text", text, ts);
                    }
                    return;
                }
                let mut pending = Vec::new();
                for b in blocks(content) {
                    if self.next >= stop {
                        return;
                    }
                    match str_at(b, "type") {
                        "text" if !str_at(b, "text").is_empty() => pending.push(str_at(b, "text")),
                        "tool_use" => {
                            if !pending.is_empty() {
                                self.emit("assistant", "text", &pending.join("\n\n"), ts);
                                pending.clear();
                                if self.next >= stop {
                                    return;
                                }
                            }
                            self.tool(str_at(b, "id"), str_at(b, "name"), &b["input"], ts);
                        }
                        _ => (),
                    }
                }
                if !pending.is_empty() {
                    self.emit("assistant", "text", &pending.join("\n\n"), ts);
                }
            }
            "user" if rec["isMeta"] != true => self.claude_user(rec, content, ts),
            _ => (),
        }
    }
    fn claude_user(&mut self, rec: &Value, content: &Value, ts: &Value) {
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
            self.finish(str_at(b, "tool_use_id"), b["is_error"] == true, &text);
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
                let message = self.emit("user", "shell", &command, ts);
                message["seq"].as_i64().unwrap_or(0)
            };
            self.pending_bash = Some(seq);
            return;
        }
        if let Some(output) = bash_output(&raw)
            && let Some(seq) = self.pending_bash.take()
        {
            if let Some(message) = self
                .messages
                .iter_mut()
                .find(|message| message["seq"].as_i64() == Some(seq))
            {
                message["output"] = output.text.into();
                message["failed"] = output.failed.into();
                message["updatedAt"] = self.stamp.into();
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
            self.change_task(id, "status", status.into());
            return;
        }
        if self.take_queued(&text).is_none() {
            self.user_message(&text, content, ts, CLAUDE_INJECTED);
        }
    }
    fn user_message(
        &mut self,
        text: &str,
        content: &Value,
        ts: &Value,
        injected_prefixes: &[&str],
    ) {
        if injected(text, injected_prefixes) {
            return;
        }
        let urls = images(content);
        if text.trim().is_empty() && urls.is_empty() {
            return;
        }
        // An interrupted question gets no result. The next message shows it is over.
        self.question = None;
        let msg = self.emit("user", "text", text, ts);
        if !urls.is_empty() {
            msg["images"] = json!(urls);
        }
    }
    fn codex_record(&mut self, rec: &Value) {
        if rec["type"] == "event_msg"
            && matches!(
                str_at(&rec["payload"], "type"),
                "turn_aborted" | "task_complete"
            )
        {
            self.question = None;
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
                self.user_message(
                    &question_reply(&text).unwrap_or(text),
                    content,
                    ts,
                    CODEX_INJECTED,
                );
            }
            "message" if p["role"] == "assistant" => {
                let text = join(content, &["output_text", "text"]);
                if !text.trim().is_empty() {
                    self.emit("assistant", "text", &text, ts);
                }
            }
            "custom_tool_call" | "function_call" => {
                let id = p["call_id"].as_str().unwrap_or_else(|| str_at(p, "id"));
                self.tool(
                    id,
                    str_at(p, "name"),
                    p.get("input").unwrap_or(&p["arguments"]),
                    ts,
                );
                if p["status"] == "error" {
                    self.finish(id, true, "")
                }
            }
            "custom_tool_call_output" | "function_call_output" => {
                let out = &p["output"];
                let text = out
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| join(out, &["text", "input_text"]));
                self.finish(
                    str_at(p, "call_id"),
                    p["is_error"] == true || p["status"] == "error",
                    &text,
                );
            }
            _ => (),
        }
    }
    pub fn task_path(&self, id: &str) -> Option<&str> {
        self.tasks.get(id)?.1["outputPath"].as_str()
    }
    pub fn snapshot(&self, after: i64, since: i64) -> Value {
        let latest = self.next - 1;
        let first = self
            .messages
            .front()
            .and_then(|m| m["seq"].as_i64())
            .unwrap_or(0);
        let reset = first > 0 && after > 0 && (after > latest || after < first - 1);
        let messages = self
            .messages
            .iter()
            .filter(|m| reset || m["seq"].as_i64().unwrap_or(0) > after)
            .collect::<Vec<_>>();
        let updates = self
            .messages
            .iter()
            .filter(|m| {
                since > 0
                    && !reset
                    && after > 0
                    && (m["kind"] == "tool" || m["kind"] == "shell" || m["images"].is_array())
                    && m["seq"].as_i64().unwrap_or(0) <= after
                    && m["updatedAt"].as_i64().unwrap_or(0) >= since
            })
            .collect::<Vec<_>>();
        let earlier = self
            .offsets
            .get(&first)
            .is_some_and(|b| b.offset > 0 || b.ordinal > 0);
        json!({"messages":messages,"toolUpdates":updates,"reset":reset,"nextSeq":latest,"earliestSeq":first,"hasEarlier":earlier,"title":self.title,"question":self.question.as_ref().map(public)})
    }
}

#[cfg(test)]
mod tests {
    use super::{Boundary, MAX_RECORD, MAX_TEXT, Timeline, clean_user_text, unwrap_pasted_content};
    use serde_json::json;

    #[test]
    fn pasted_content_wrapper_is_transport_not_text() {
        let tagged = "<pasted_content id=\"81c6\">\n1. one\n2. two\n</pasted_content id=\"81c6\">";
        assert_eq!(unwrap_pasted_content(tagged), "1. one\n2. two");
        assert_eq!(
            unwrap_pasted_content("before <pasted_content>inside</pasted_content> after"),
            "before inside after"
        );
        assert_eq!(unwrap_pasted_content("plain message"), "plain message");
        assert_eq!(
            unwrap_pasted_content("<pasted_content id=\"x\">unterminated"),
            "<pasted_content id=\"x\">unterminated"
        );
    }

    #[test]
    fn bash_transport_tags_are_not_user_text() {
        assert_eq!(
            clean_user_text("<bash-input> ssh spark 'true'</bash-input>"),
            "ssh spark 'true'"
        );
        assert_eq!(
            clean_user_text("<bash-stdout>out\nmore</bash-stdout><bash-stderr>err</bash-stderr>"),
            "out\nmore\nerr"
        );
        assert_eq!(clean_user_text("plain message"), "plain message");
    }

    #[test]
    fn a_question_is_open_until_its_result_a_new_message_or_the_end_of_the_turn() {
        let input = json!({"questions":[{"question":"Which one?","header":"Pick","options":[{"label":"One","description":""}]}]});
        let claude = |role: &str, content| json!({"type":role,"timestamp":"t","message":{"role":role,"content":content}});
        let ask = claude(
            "assistant",
            json!([{"type":"tool_use","id":"q1","name":"AskUserQuestion","input":input}]),
        );
        let result = |id: &str| {
            claude(
                "user",
                json!([{"type":"tool_result","tool_use_id":id,"content":"ok"}]),
            )
        };
        let stopped = claude(
            "user",
            json!([{"type":"text","text":"[Request interrupted by user for tool use]"}]),
        );
        let other = claude("assistant", json!([{"type":"text","text":"Meanwhile"}]));
        let codex = |kind: &str, payload| json!({"type":kind,"timestamp":"t","payload":payload});
        let call = codex(
            "response_item",
            json!({"type":"function_call","call_id":"q1","name":"request_user_input","arguments":input.to_string()}),
        );
        let output = codex(
            "response_item",
            json!({"type":"function_call_output","call_id":"q1","output":"{}"}),
        );
        let aborted = codex("event_msg", json!({"type":"turn_aborted"}));
        for (is_codex, ask, next, open) in [
            (false, &ask, &other, true),
            (false, &ask, &result("q0"), true),
            (false, &ask, &result("q1"), false),
            (false, &ask, &stopped, false),
            (true, &call, &output, false),
            (true, &call, &aborted, false),
        ] {
            let mut timeline = Timeline::new(is_codex, String::new());
            timeline.feed(format!("{ask}\n").as_bytes(), 0);
            assert_eq!(timeline.snapshot(0, 0)["question"]["id"], "q1");
            timeline.feed(format!("{next}\n").as_bytes(), 0);
            assert_eq!(timeline.question.is_some(), open, "after {next}");
        }
    }

    #[test]
    fn identical_queued_messages_are_counted_separately() {
        let mut timeline = Timeline::new(false, String::new());
        let enqueue = json!({"type":"queue-operation","operation":"enqueue","content":"same","timestamp":"t"});
        let user =
            json!({"type":"user","timestamp":"t","message":{"role":"user","content":"same"}});
        timeline.feed(format!("{enqueue}\n{enqueue}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 2);
        timeline.feed(format!("{user}\n{user}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 2);
        timeline.feed(format!("{user}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 3);
    }

    #[test]
    fn one_oversized_text_is_cut_and_a_malformed_record_cannot_grow() {
        let mut timeline = Timeline::new(false, String::new());
        let huge = "x".repeat(MAX_TEXT + 10);
        let record =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":huge}]}});
        timeline.feed(format!("{record}\n").as_bytes(), 0);
        assert!(timeline.messages[0]["text"].as_str().unwrap().len() <= MAX_TEXT);
        let mut broken = vec![b'x'; MAX_RECORD + 1];
        timeline.feed(&broken, 0);
        assert!(timeline.partial.is_empty());
        broken.extend_from_slice(b"\n");
        timeline.feed(
            b"\n{\"type\":\"assistant\",\"message\":{\"content\":\"ok\"}}\n",
            0,
        );
        assert_eq!(timeline.messages.len(), 2);
    }

    #[test]
    fn queued_command_attachment_adds_its_image() {
        let mut timeline = Timeline::new(false, String::new());
        let records = format!(
            "{}\n{}\n",
            json!({"type":"queue-operation","operation":"enqueue","content":"hello","timestamp":"t"}),
            json!({"type":"attachment","timestamp":"t","attachment":{"type":"queued_command","prompt":[{"type":"text","text":"hello"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]}})
        );
        timeline.feed(records.as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(timeline.messages[0]["text"].as_str(), Some("hello"));
        assert_eq!(
            timeline.messages[0]["images"],
            json!(["data:image/png;base64,AAAA"])
        );
    }

    #[test]
    fn background_task_notification_clears_running_shell() {
        let mut timeline = Timeline::new(false, String::new());
        timeline.tool(
            "call_1",
            "Bash",
            &json!({"command": "sleep 1"}),
            &json!("t"),
        );
        timeline.finish(
            "call_1",
            false,
            "Command running in background with ID: task1. Output is being written to: /tmp/task1.output",
        );
        let notification = json!({"type":"queue-operation","operation":"enqueue","timestamp":"t","content":"<task-notification>\n<task-id>task1</task-id>\n<tool-use-id>call_1</tool-use-id>\n<status>completed</status>\n</task-notification>"});
        timeline.feed(format!("{notification}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        let tool = &timeline.messages[0]["tool"];
        assert_eq!(tool["status"].as_str(), Some("ok"));
    }

    #[test]
    fn async_agent_launch_stays_running_until_its_notification() {
        let mut timeline = Timeline::new(false, String::new());
        timeline.tool(
            "call_1",
            "Agent",
            &json!({"description": "Fix stale label races", "subagent_type": "general-purpose"}),
            &json!("t"),
        );
        timeline.finish(
            "call_1",
            false,
            "Async agent launched successfully. (This tool result is internal metadata.)\n\
             agentId: a3a8383e1d72bfc1b (internal ID - do not mention to user.)\n\
             output_file: /tmp/tasks/a3a8383e1d72bfc1b.output",
        );
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(
            timeline.messages[0]["tool"]["status"].as_str(),
            Some("running")
        );
        assert_eq!(
            timeline.messages[0]["tool"]["taskId"].as_str(),
            Some("a3a8383e1d72bfc1b")
        );
        let notification = json!({"type":"queue-operation","operation":"enqueue","timestamp":"t","content":"<task-notification>\n<task-id>a3a8383e1d72bfc1b</task-id>\n<status>completed</status>\n</task-notification>"});
        timeline.feed(format!("{notification}\n").as_bytes(), 0);
        assert_eq!(timeline.messages[0]["tool"]["status"].as_str(), Some("ok"));
    }

    #[test]
    fn bash_command_and_output_become_one_shell_message() {
        let mut timeline = Timeline::new(false, String::new());
        let records = format!(
            "{}\n{}\n",
            json!({"type":"user","timestamp":"t","message":{"role":"user","content":"<bash-input> echo hi </bash-input>"}}),
            json!({"type":"user","timestamp":"t","message":{"role":"user","content":"<bash-stdout>hi</bash-stdout><bash-stderr></bash-stderr>"}})
        );
        timeline.feed(records.as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        let message = &timeline.messages[0];
        assert_eq!(message["role"].as_str(), Some("user"));
        assert_eq!(message["kind"].as_str(), Some("shell"));
        assert_eq!(message["text"].as_str(), Some("echo hi"));
        assert_eq!(message["output"].as_str(), Some("hi"));
        assert_eq!(message["failed"], false);
    }

    fn user(text: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"user","timestamp":"t","message":{"role":"user","content":text}})
        )
    }

    /// A valid record longer than `MAX_RECORD`. Parsing it would emit "big".
    fn oversized() -> String {
        let pad = "x".repeat(MAX_RECORD);
        format!(
            "{}\n",
            json!({"type":"user","message":{"role":"user","content":"big"},"pad":pad})
        )
    }

    #[test]
    fn a_complete_oversized_record_is_skipped_before_parsing() {
        let big = oversized();
        let mut timeline = Timeline::new(false, String::new());
        let data = format!("{big}{}", user("after"));
        timeline.feed(data.as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(timeline.messages[0]["text"], "after");
        let boundary = timeline.offsets[&1];
        assert_eq!(boundary.offset, big.len() as u64);
        assert_eq!(boundary.end, data.len() as u64);
    }

    #[test]
    fn an_oversized_partial_record_is_discarded_through_its_newline() {
        // The tail chunk is itself a valid record line. Without the skip state
        // it would be emitted as a message.
        let mut timeline = Timeline::new(false, String::new());
        let head = "{\"type\":\"assistant\",\"pad\":\"".to_owned() + &"x".repeat(MAX_RECORD);
        let tail = user("tail");
        let after = user("after");
        timeline.feed(head.as_bytes(), 0);
        assert!(timeline.skipping);
        timeline.feed(&b"yyyy"[..], head.len() as u64);
        assert!(timeline.partial.is_empty());
        let start = head.len() as u64 + 4;
        timeline.feed(format!("{}{after}", tail).as_bytes(), start);
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(timeline.messages[0]["text"], "after");
        let expected = start + tail.len() as u64;
        assert_eq!(timeline.offsets[&1].offset, expected);
    }

    #[test]
    fn a_page_that_starts_inside_an_oversized_record_skips_its_tail() {
        let big = oversized();
        let first = user("first");
        let data = format!("{first}{big}{}", user("last"));
        // Start the page part way into the oversized record, as `earlier()`
        // does when its chunk start lands mid-record.
        let start = first.len() + 100;
        let mut page = Timeline::new(false, String::new());
        page.skipping = true;
        page.feed_until(&data.as_bytes()[start..], start as u64, None::<Boundary>);
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0]["text"], "last");
    }

    #[test]
    fn trimming_keeps_the_newest_messages_and_their_offsets() {
        let mut timeline = Timeline::new(false, String::new());
        let text = "y".repeat(MAX_TEXT - 10);
        let mut data = String::new();
        for _ in 0..20 {
            data.push_str(&user(&text));
        }
        timeline.feed(data.as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 20);
        timeline.trim_to(5 * MAX_TEXT);
        assert!(timeline.bytes() <= 5 * MAX_TEXT);
        assert_eq!(timeline.messages.front().unwrap()["seq"], 17);
        assert!(timeline.offsets.contains_key(&1));
    }
}
