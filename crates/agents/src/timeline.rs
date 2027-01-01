//! The messages of one conversation, built from the records of its transcript.
use crate::{
    Agent,
    question::{public, read_open},
    tools,
};
use rc_troll_core::l1_entities::{envelope::Envelope, question::Open, turns::Turns};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
/// Small enough that one chunk holds fewer messages than a page leaves free.
const RESULT_CHUNK: usize = 16 * 1024;
const MAX_PENDING: usize = 2_048;
const MAX_TASKS: usize = 1_024;
pub(crate) const MAX_QUEUED: usize = 1_024;
const MAX_TEXT: usize = 1_048_576;
const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) fn str_at<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or("")
}
pub(crate) fn blocks(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub(crate) fn join(value: &Value, kinds: &[&str]) -> String {
    blocks(value)
        .iter()
        .filter(|b| kinds.contains(&str_at(b, "type")))
        .filter_map(|b| b["text"].as_str())
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
pub(crate) fn images(value: &Value) -> Vec<String> {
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
                // Pi writes both fields into the block itself.
                "image" if b["data"].is_string() => (str_at(b, "mimeType"), str_at(b, "data")),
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
pub(crate) fn injected(text: &str, prefixes: &[&str]) -> bool {
    let body = text.trim_start();
    prefixes.iter().any(|prefix| body.starts_with(prefix))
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

/// A tool call in a reply.
pub(crate) struct Call<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub input: &'a Value,
}

#[derive(Clone, Copy)]
pub struct Boundary {
    pub offset: u64,
    pub end: u64,
    pub ordinal: usize,
}
pub struct Timeline {
    agent: &'static dyn Agent,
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
    /// How each task ended, also when its start is not in this part of the transcript.
    pub ended: HashMap<String, Value>,
    /// One queue per identical text. A mid-turn duplicate is a second
    /// occurrence, not the same message seen twice.
    pub(crate) queued: HashMap<String, VecDeque<i64>>,
    pub(crate) queued_total: usize,
    pub(crate) pending_bash: Option<i64>,
    /// The question the agent waits on. Its result, or a new message, closes it.
    pub question: Option<Open>,
    pub turns: Turns,
    /// The id and the text so far of the reply that the newest records belong to.
    pub(crate) reply: (String, String),
    /// The id of the turn that took the newest message, or of the newest reply, as the agent
    /// needs it.
    pub(crate) turn: String,
    /// When the transcript last grew.
    grew: Instant,
    pub(crate) stamp: i64,
}
impl Timeline {
    pub fn new(agent: &'static dyn Agent, title: String) -> Self {
        let mut turns = Turns::default();
        turns.rights = agent.first_rights();
        Self {
            agent,
            title,
            next: 1,
            messages: Default::default(),
            offsets: Default::default(),
            offset_order: Default::default(),
            partial: Vec::new(),
            skipping: false,
            pending: Default::default(),
            tasks: Default::default(),
            ended: Default::default(),
            queued: Default::default(),
            queued_total: 0,
            pending_bash: None,
            question: None,
            turns,
            reply: Default::default(),
            turn: String::new(),
            grew: Instant::now(),
            stamp: 0,
        }
    }
    /// How long the transcript has not grown.
    pub fn quiet(&self) -> Duration {
        self.grew.elapsed()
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
    pub(crate) fn take_queued(&mut self, text: &str) -> Option<i64> {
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
    /// Mark the oldest unreceived queued message with this text as received.
    /// The queue entry stays until the attachment record that follows takes it.
    pub(crate) fn received_queued(&mut self, text: &str, ts: &Value) -> Option<i64> {
        let text = text.trim();
        let seq = {
            let queue = self.queued.get(text)?;
            queue.iter().copied().find(|seq| {
                self.messages
                    .iter()
                    .find(|message| message["seq"].as_i64() == Some(*seq))
                    .is_some_and(|message| message.get("receivedAt").is_none())
            })?
        };
        self.mark_received(seq, ts);
        Some(seq)
    }
    pub(crate) fn mark_received(&mut self, seq: i64, ts: &Value) {
        let Some(received) = ts.as_str().filter(|value| !value.is_empty()) else {
            return;
        };
        let Some(message) = self
            .messages
            .iter_mut()
            .find(|message| message["seq"].as_i64() == Some(seq))
        else {
            return;
        };
        if message.get("receivedAt").is_none() {
            message["receivedAt"] = json!(received);
            message["updatedAt"] = self.stamp.into();
        }
    }
    pub fn feed(&mut self, data: &[u8], start: u64) {
        self.feed_until(data, start, None);
    }
    /// A single Claude record can contain several visible messages. Stop at
    /// the selected message inside the boundary record when paging backward.
    pub fn feed_until(&mut self, data: &[u8], start: u64, boundary: Option<Boundary>) {
        self.stamp = now_ms();
        if !data.is_empty() {
            self.grew = Instant::now();
        }
        let Some((mut bytes, mut position)) = self.skip_tail(data, start) else {
            return;
        };
        while let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
            let line = &bytes[..pos];
            let size = self.partial.len() + line.len() + 1;
            if let Some(rec) = self.complete_record(line) {
                let before = self.next;
                let stop = boundary
                    .filter(|b| b.offset == position)
                    .map_or(i64::MAX, |b| before + b.ordinal as i64);
                self.agent.record(self, &rec, stop);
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
    pub(crate) fn emit(&mut self, role: &str, kind: &str, text: &str, ts: &Value) -> &mut Value {
        let seq = self.next;
        self.next += 1;
        if self.messages.len() == MAX_MESSAGES {
            self.messages.pop_front();
        }
        let text = bounded(text);
        self.messages.push_back(json!({"seq":seq,"role":role,"kind":kind,"text":text,"ts":ts.as_str(),"updatedAt":self.stamp}));
        self.messages.back_mut().expect("just appended")
    }
    /// Add a message to the agent. One from another agent names its sender beside the text.
    pub(crate) fn user_text(&mut self, text: &str, ts: &Value) -> &mut Value {
        let Some((from, text)) = Envelope::open(text) else {
            return self.emit("user", "text", text, ts);
        };
        let message = self.emit("user", "text", text, ts);
        message["from"] = json!({
            "title": from.title,
            "agent": from.agent,
            "host": from.host,
            "step": from.step,
            "task": from.task.as_str(),
        });
        message
    }
    /// Add the blocks of one reply. The texts between two tool calls are one message.
    pub(crate) fn said<'a>(
        &mut self,
        content: &'a Value,
        ts: &Value,
        stop: i64,
        call: impl Fn(&'a Value) -> Option<Call<'a>>,
    ) {
        let mut texts = Vec::new();
        for block in blocks(content) {
            let text = str_at(block, "text");
            if block["type"] == "text" && !text.is_empty() {
                texts.push(text);
            }
            let Some(call) = call(block) else { continue };
            self.say(&mut texts, ts, stop);
            if self.next >= stop {
                return;
            }
            self.tool(call.id, call.name, call.input, ts);
        }
        self.say(&mut texts, ts, stop);
    }
    fn say(&mut self, texts: &mut Vec<&str>, ts: &Value, stop: i64) {
        if !texts.is_empty() && self.next < stop {
            self.emit("assistant", "text", &texts.join("\n\n"), ts);
            texts.clear();
        }
    }
    pub(crate) fn tool(&mut self, id: &str, name: &str, input: &Value, ts: &Value) {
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
    pub(crate) fn change_task(&mut self, id: &str, key: &str, value: Value) {
        if key == "status" {
            if self.ended.len() >= MAX_TASKS {
                self.ended.clear();
            }
            self.ended.insert(id.into(), value.clone());
        }
        if let Some((seq, tool)) = self.tasks.get_mut(id) {
            tool[key] = value;
            let (seq, tool) = (*seq, tool.clone());
            self.publish_tool(seq, &tool);
        }
    }
    pub(crate) fn finish(&mut self, id: &str, failed: bool, text: &str) {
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
        if tool["name"] == "Bash" && tools::moved_to_background(text) {
            tool["background"] = true.into();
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
            // Only an open task shows its whole command. The other rows stay small.
            if let Some(fields) = tool.as_object_mut() {
                fields.remove("command");
            }
        }
        self.publish_tool(seq, &tool);
    }
    pub(crate) fn user_message(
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
        let seq = {
            let msg = self.user_text(text, ts);
            if !urls.is_empty() {
                msg["images"] = json!(urls);
            }
            msg["seq"].as_i64().unwrap_or(0)
        };
        self.mark_received(seq, ts);
    }
    /// Whether the result of this tool call has not arrived.
    pub fn waits_for(&self, id: &str) -> bool {
        self.pending.contains_key(id)
    }
    /// Feed records that follow the messages, only for what they tell about these messages.
    pub fn feed_results(&mut self, data: &[u8], start: u64) {
        let kept = self.messages.len();
        for (number, chunk) in data.chunks(RESULT_CHUNK).enumerate() {
            self.feed(chunk, start + (number * RESULT_CHUNK) as u64);
            // A full timeline drops its oldest message, so remove the new ones early.
            self.messages.truncate(kept);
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
                    && (m["kind"] == "tool"
                        || m["kind"] == "shell"
                        || m["images"].is_array()
                        || m["receivedAt"].is_string())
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
    use super::{Boundary, MAX_RECORD, MAX_TEXT, Timeline};
    use crate::{
        claude::{clean_user_text, unwrap_pasted_content},
        find,
    };
    use rc_troll_core::l1_entities::envelope::{Envelope, TaskId};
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

    /// The client writes the summary as a user message, but no person typed it.
    #[test]
    fn a_compaction_summary_is_not_a_message_of_the_person() {
        let summary = "This session continues. <bash-input>made up</bash-input>";
        let record = json!({"type":"user","timestamp":"t","isCompactSummary":true,
            "message":{"role":"user","content":summary}});
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        timeline.feed(format!("{record}\n").as_bytes(), 0);
        let message = &timeline.messages[0];
        assert_eq!(message["kind"], "compact");
        assert_eq!(message["role"], "user", "an old client shows it as before");
        assert_eq!(message["text"], summary);
    }

    #[test]
    fn an_interruption_is_not_a_message_of_the_person() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        let note = "[Request interrupted by user]";
        for content in [
            json!("Go on"),
            json!([{"type":"text","text":note}]),
            json!(note),
            json!([{"type":"text","text":format!("Why {note}?")}]),
        ] {
            let record =
                json!({"type":"user","timestamp":"t","message":{"role":"user","content":content}});
            timeline.feed(format!("{record}\n").as_bytes(), 0);
        }
        let kinds: Vec<_> = timeline
            .messages
            .iter()
            .map(|m| m["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["text", "interrupted", "text", "text"]);
        assert_eq!(
            timeline.messages[1]["text"], note,
            "an old client shows it as before"
        );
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
            let mut timeline = Timeline::new(
                find(if is_codex { "codex" } else { "claude" }).unwrap(),
                String::new(),
            );
            timeline.feed(format!("{ask}\n").as_bytes(), 0);
            assert_eq!(timeline.snapshot(0, 0)["question"]["id"], "q1");
            timeline.feed(format!("{next}\n").as_bytes(), 0);
            assert_eq!(timeline.question.is_some(), open, "after {next}");
        }
    }

    fn codex_user(text: &str) -> String {
        let content = json!([{"type":"input_text","text":text}]);
        let payload = json!({"type":"message","role":"user","content":content});
        format!(
            "{}\n",
            json!({"type":"response_item","timestamp":"t","payload":payload})
        )
    }
    fn enqueue(text: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"queue-operation","operation":"enqueue","content":text,"timestamp":"t"})
        )
    }

    #[test]
    fn a_message_from_an_agent_names_its_sender_and_never_the_session() {
        let envelope = Envelope {
            task: TaskId::from_number(7),
            step: 2,
            title: "Fix login".into(),
            agent: "codex".into(),
            host: "Local".into(),
        };
        let text = envelope.seal("Which port?\n\nThe old one is 80.");
        let from =
            json!({"title":"Fix login","agent":"codex","host":"Local","step":2,"task":"00000007"});
        let image = json!({"type":"attachment","timestamp":"t","attachment":{"type":"queued_command","prompt":[
            {"type":"text","text":text},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]}});
        for (agent, records) in [
            ("claude", user(&text)),
            ("codex", codex_user(&text)),
            // The page shows a message while it waits, and only once.
            ("claude", enqueue(&text)),
            ("claude", enqueue(&text) + &user(&text)),
            ("claude", format!("{image}\n")),
        ] {
            let mut timeline = Timeline::new(find(agent).unwrap(), String::new());
            timeline.feed(records.as_bytes(), 0);
            let shown = timeline.snapshot(0, 0);
            let messages = shown["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 1, "{records}");
            assert_eq!(messages[0]["text"], "Which port?\n\nThe old one is 80.");
            assert_eq!(messages[0]["from"], from);
            assert_eq!(shown["title"], "");
        }
    }

    #[test]
    fn every_other_message_stays_as_it_is() {
        let quoted = "See this: [rc-troll 00000007, step 1 of 4: from agent session";
        for text in ["  Hello\n\n there ", quoted, "[rc-troll 00000007] Hello"] {
            for (agent, record, received) in [
                ("claude", user(text), true),
                ("claude", enqueue(text), false),
                ("codex", codex_user(text), true),
            ] {
                let mut timeline = Timeline::new(find(agent).unwrap(), String::new());
                timeline.feed(record.as_bytes(), 0);
                let stamp = timeline.messages[0]["updatedAt"].clone();
                let message = if received {
                    json!({"seq":1,"role":"user","kind":"text","text":text,"ts":"t","updatedAt":stamp,"receivedAt":"t"})
                } else {
                    json!({"seq":1,"role":"user","kind":"text","text":text,"ts":"t","updatedAt":stamp})
                };
                assert_eq!(timeline.messages[0].to_string(), message.to_string());
            }
        }
    }

    #[test]
    fn a_queued_message_is_received_when_claude_absorbs_it() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        timeline.feed(enqueue("hello").as_bytes(), 0);
        assert_eq!(timeline.messages[0]["ts"].as_str(), Some("t"));
        assert!(timeline.messages[0].get("receivedAt").is_none());
        let first = timeline.snapshot(0, 0);
        let after = first["nextSeq"].as_i64().unwrap();
        let since = timeline.messages[0]["updatedAt"].as_i64().unwrap();
        let remove = json!({"type":"queue-operation","operation":"remove","reason":"absorbed_mid_turn","content":"hello","timestamp":"later"});
        timeline.feed(format!("{remove}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(timeline.messages[0]["ts"].as_str(), Some("t"));
        assert_eq!(timeline.messages[0]["receivedAt"].as_str(), Some("later"));
        let next = timeline.snapshot(after, since);
        assert!(next["messages"].as_array().unwrap().is_empty());
        assert!(
            next["toolUpdates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["seq"] == 1 && message["receivedAt"] == "later")
        );
        let attachment = json!({"type":"attachment","timestamp":"t","attachment":{"type":"queued_command","prompt":"hello"}});
        timeline.feed(format!("{attachment}\n").as_bytes(), 0);
        assert_eq!(timeline.messages.len(), 1);
        assert_eq!(timeline.messages[0]["receivedAt"].as_str(), Some("later"));
    }

    #[test]
    fn identical_absorbed_messages_are_received_in_order() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        let first = json!({"type":"queue-operation","operation":"enqueue","content":"same","timestamp":"one"});
        let second = json!({"type":"queue-operation","operation":"enqueue","content":"same","timestamp":"two"});
        timeline.feed(format!("{first}\n{second}\n").as_bytes(), 0);
        let absorbed = |at: &str| {
            format!(
                "{}\n",
                json!({"type":"queue-operation","operation":"remove","reason":"absorbed_mid_turn","content":"same","timestamp":at})
            )
        };
        timeline.feed(absorbed("three").as_bytes(), 0);
        assert_eq!(timeline.messages[0]["receivedAt"].as_str(), Some("three"));
        assert!(timeline.messages[1].get("receivedAt").is_none());
        timeline.feed(absorbed("four").as_bytes(), 0);
        assert_eq!(timeline.messages[1]["receivedAt"].as_str(), Some("four"));
    }

    #[test]
    fn identical_queued_messages_are_counted_separately() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
    fn a_command_that_moves_to_the_background_becomes_a_task_and_other_output_does_not() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
        // Copied from a Claude Code 2.1.358 transcript, with a shorter path.
        let moved = "Command did not complete within its 120s timeout and was moved to the background (ID: b1). Output is being written to: /tmp/tasks/b1.output. You will be notified when it completes.";
        let mut run = |id: &str, text: &str| {
            timeline.tool(id, "Bash", &json!({"command":"make"}), &json!("t"));
            timeline.finish(id, false, text);
            timeline.messages.back().unwrap()["tool"].clone()
        };
        let tool = run("call_1", moved);
        assert_eq!(tool["status"], "running");
        assert_eq!(tool["background"], true);
        assert_eq!(tool["taskId"], "b1");
        assert_eq!(tool["outputPath"], "/tmp/tasks/b1.output");
        assert_eq!(tool["command"], "make");
        let message = "Command was moved to the background (ID: b2) so that a message that arrived while it was running can reach you; it was not interrupted. Output is being written to: /tmp/tasks/b2.output. You will be notified when it completes.";
        let tool = run("call_3", message);
        assert_eq!(tool["taskId"], "b2");
        assert_eq!(tool["outputPath"], "/tmp/tasks/b2.output");
        let tool = run("call_2", &format!("log:\n{moved}"));
        assert_eq!(tool["status"], "ok");
        assert!(tool.get("taskId").is_none());
        assert!(tool.get("command").is_none(), "a finished row stays small");
    }

    #[test]
    fn async_agent_launch_stays_running_until_its_notification() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
        let mut page = Timeline::new(find("claude").unwrap(), String::new());
        page.skipping = true;
        page.feed_until(&data.as_bytes()[start..], start as u64, None::<Boundary>);
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0]["text"], "last");
    }

    #[test]
    fn trimming_keeps_the_newest_messages_and_their_offsets() {
        let mut timeline = Timeline::new(find("claude").unwrap(), String::new());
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
