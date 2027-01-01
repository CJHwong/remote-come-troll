//! Find text in the whole transcript of one session, also in the part that no page loaded.
//!
//! A search reads the file with a parser of its own and holds the session's lock only to
//! start and to number its results, so the live view of the session goes on. A result has the
//! number that the live timeline uses for the message, so the page can tell whether it
//! already shows it.
use super::{Key, Source, Store, Tailer};
use crate::{
    discovery::Session,
    error::{ApiError, Result},
};
use rc_troll_agents::timeline::{Boundary, Timeline};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    io,
    ops::Range,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

const QUERY_CHARS: usize = 200;
const READER_CHARS: usize = 64;
const RESULTS: usize = 50;
/// How much of a transcript one search reads, counted from its end. A remote one crosses ssh.
const LOCAL_BYTES: u64 = 256 * 1024 * 1024;
const REMOTE_BYTES: u64 = 64 * 1024 * 1024;
/// A dropped request stops between two reads, so a read also bounds the wasted work. With
/// larger local reads the allocator kept hundreds of megabytes after some searches.
const LOCAL_READ: u64 = 1024 * 1024;
const REMOTE_READ: u64 = 8_000_000;
/// The parser keeps only its newest messages. This little text never holds more than those.
const FEED: usize = 16 * 1024;
const KEEP_BYTES: usize = 1024 * 1024;
const SCANS: usize = 2;
const SCAN_TIME: Duration = Duration::from_secs(60);
const SNIPPET_BEFORE: usize = 50;
const SNIPPET_AFTER: usize = 120;
/// The messages around a result that one jump loads.
const AROUND_BEFORE: usize = 20;
const AROUND_AFTER: usize = 40;
/// Read past the last one, because the result of a tool call comes after the call.
const AROUND_MORE: i64 = 200;
/// Read from before the first one, because a record can repeat a message that waited.
const AROUND_LEAD: u64 = 1024 * 1024;
const AROUND_READ: u64 = 8_000_000;
/// As many places of older messages as `earlier()` keeps.
const PLACES: usize = 10_000;

/// The newest search of each reader in each session, and the slots that all scans share.
pub(super) struct Desk {
    newest: Mutex<HashMap<(Key, String), u64>>,
    started: AtomicU64,
    slots: Semaphore,
}
impl Default for Desk {
    fn default() -> Self {
        Self {
            newest: Mutex::default(),
            started: AtomicU64::new(0),
            slots: Semaphore::new(SCANS),
        }
    }
}
impl Desk {
    fn take(&self, key: Key, reader: &str) -> Turn<'_> {
        let place = (key, reader.to_owned());
        let number = self.started.fetch_add(1, Ordering::Relaxed);
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        newest.insert(place.clone(), number);
        drop(newest);
        Turn {
            desk: self,
            place,
            number,
        }
    }
}
/// One search. It is over when the same reader starts another one in the session.
struct Turn<'a> {
    desk: &'a Desk,
    place: (Key, String),
    number: u64,
}
impl Turn<'_> {
    fn check(&self) -> Result<()> {
        let newest = self.desk.newest.lock();
        let newest = newest.unwrap_or_else(PoisonError::into_inner);
        if newest.get(&self.place) == Some(&self.number) {
            return Ok(());
        }
        Err(ApiError::new(
            409,
            "superseded",
            "A newer search replaced this one.",
        ))
    }
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let newest = self.desk.newest.lock();
        let mut newest = newest.unwrap_or_else(PoisonError::into_inner);
        if newest.get(&self.place) == Some(&self.number) {
            newest.remove(&self.place);
        }
    }
}

/// The characters without case, and with one space for each run of white space, each with
/// its place in the text.
fn folded(text: &str) -> impl Iterator<Item = (char, Range<usize>)> + '_ {
    let mut in_space = false;
    text.char_indices().flat_map(move |(at, letter)| {
        let is_space = letter.is_whitespace();
        let repeats = is_space && std::mem::replace(&mut in_space, is_space);
        in_space = is_space;
        let plain = if is_space { ' ' } else { letter };
        let place = at..at + letter.len_utf8();
        plain
            .to_lowercase()
            .filter(move |_| !repeats)
            .map(move |lower| (lower, place.clone()))
    })
}
struct Query(String);
impl Query {
    fn new(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::new(400, "query", "Type the text to find."));
        }
        if text.chars().count() > QUERY_CHARS {
            return Err(ApiError::new(
                400,
                "query",
                "The text to find is too long. Use at most 200 characters.",
            ));
        }
        Ok(Self(folded(text).map(|(letter, _)| letter).collect()))
    }
    fn find(&self, text: &str) -> Option<Range<usize>> {
        let flat: String = folded(text).map(|(letter, _)| letter).collect();
        let first = flat.find(&self.0)?;
        let last = first + self.0.len();
        let mut at = 0;
        let mut found: Option<Range<usize>> = None;
        for (letter, place) in folded(text) {
            at += letter.len_utf8();
            if at > first {
                found.get_or_insert(place.clone()).end = place.end;
            }
            if at >= last {
                break;
            }
        }
        found
    }
}

fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for letter in text.chars() {
        if !letter.is_whitespace() {
            line.push(letter);
        } else if !line.ends_with(' ') {
            line.push(' ');
        }
    }
    line
}
/// The words around a match as plain text. The page marks the match and adds no HTML.
fn snippet(text: &str, found: &Range<usize>) -> Value {
    let (before, after) = (&text[..found.start], &text[found.end..]);
    let from = before.char_indices().rev().nth(SNIPPET_BEFORE - 1);
    let to = after.char_indices().nth(SNIPPET_AFTER);
    let from = from.map_or(0, |(at, _)| at);
    let to = to.map_or(after.len(), |(at, _)| at);
    let (lead, tail) = (
        if from > 0 { "…" } else { "" },
        if to < after.len() { "…" } else { "" },
    );
    json!({
        "before": format!("{lead}{}", one_line(&before[from..])),
        "match": one_line(&text[found.clone()]),
        "after": format!("{}{tail}", one_line(&after[..to])),
    })
}

fn without_reminders(text: &str) -> Cow<'_, str> {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut text = Cow::Borrowed(text);
    while let Some(start) = text.find(OPEN)
        && let Some(length) = text[start..].find(CLOSE)
    {
        let end = start + length + CLOSE.len();
        text = Cow::Owned(format!("{}{}", &text[..start], &text[end..]));
    }
    text
}
/// The words of the user or the agent as the page shows them. Tool calls and their output,
/// the notices of teammates and the note of an interruption are not among them.
fn words(message: &Value) -> Option<Cow<'_, str>> {
    let text = message["text"].as_str()?;
    if message["kind"] == "tool" || message["kind"] == "interrupted" || text.is_empty() {
        return None;
    }
    // A summary of a compaction can quote any of the marks that are cut below.
    let whole = message["role"] != "user" || message["kind"] == "compact";
    if whole || message["from"].is_object() {
        return Some(Cow::Borrowed(text));
    }
    (!text.contains("<teammate-message")).then(|| without_reminders(text))
}

struct Hit {
    seq: i64,
    boundary: Boundary,
    shown: Value,
}
/// The state of one scan. It owns everything, so a blocking thread can take it along.
struct Scan {
    query: Query,
    parser: Timeline,
    seen: i64,
    hits: VecDeque<Hit>,
    total: usize,
}
impl Scan {
    fn new(source: &Source, query: Query, start: u64) -> Self {
        let mut parser = Timeline::new(source.agent, String::new());
        // A scan that starts past zero starts inside a record.
        parser.skipping = start > 0;
        Self {
            query,
            parser,
            seen: 0,
            hits: VecDeque::new(),
            total: 0,
        }
    }
    fn feed(&mut self, bytes: &[u8], start: u64) {
        let mut at = start;
        let mut unchecked = 0;
        for part in bytes.chunks(FEED) {
            self.parser.feed(part, at);
            at += part.len() as u64;
            self.look();
            unchecked += part.len();
            if unchecked >= KEEP_BYTES {
                self.parser.trim_to(KEEP_BYTES);
                unchecked = 0;
            }
        }
    }
    fn look(&mut self) {
        let fresh = self.parser.next - 1 - self.seen;
        let skip = (self.parser.messages.len() as i64 - fresh).max(0) as usize;
        self.seen = self.parser.next - 1;
        for message in self.parser.messages.iter().skip(skip) {
            let Some(text) = words(message) else { continue };
            let Some(found) = self.query.find(&text) else {
                continue;
            };
            let Some(seq) = message["seq"].as_i64() else {
                continue;
            };
            let Some(boundary) = self.parser.offsets.get(&seq).copied() else {
                continue;
            };
            let mut shown = snippet(&text, &found);
            shown["role"] = message["role"].clone();
            shown["kind"] = message["kind"].clone();
            shown["ts"] = message["ts"].clone();
            shown["from"] = message["from"]["title"].clone();
            self.total += 1;
            self.hits.push_back(Hit {
                seq,
                boundary,
                shown,
            });
            if self.hits.len() > RESULTS {
                self.hits.pop_front();
            }
        }
    }
}

/// What a scan needs of the live timeline, taken under its lock.
struct Start {
    source: Source,
    inode: Option<u64>,
    end: u64,
    next: i64,
    first: Option<(i64, Boundary)>,
}
impl Start {
    fn of(tailer: &Tailer) -> Self {
        let offsets = &tailer.timeline.offsets;
        let first = offsets.iter().min_by_key(|(seq, _)| **seq);
        // A record without its newline is not a message yet.
        let end = tailer.offset - tailer.timeline.partial.len() as u64;
        Self {
            source: tailer.source.clone(),
            inode: tailer.inode,
            end,
            next: tailer.timeline.next,
            first: first.map(|(seq, boundary)| (*seq, *boundary)),
        }
    }
    /// The distance from a number of the scan to the live number of the same message. Both
    /// count each message once, so one message that both know is enough.
    fn shift(&self, parser: &Timeline) -> i64 {
        let common = self.first.and_then(|(live, boundary)| {
            let mut own = parser.offsets.iter();
            own.find(|(_, other)| same(other, &boundary))
                .map(|(seq, _)| live - seq)
        });
        common.unwrap_or(self.next - parser.next)
    }
}
fn same(one: &Boundary, other: &Boundary) -> bool {
    one.offset == other.offset && one.ordinal == other.ordinal
}
/// An offline host would hold the request until ssh gives up.
fn reachable(s: &Session) -> Result<()> {
    if s.connection != "offline" {
        return Ok(());
    }
    Err(ApiError::new(
        409,
        "offline",
        "This session's host is offline.",
    ))
}
fn moved() -> ApiError {
    ApiError::new(409, "moved", "The conversation has changed. Search again.")
}
fn no_transcript() -> ApiError {
    ApiError::new(409, "transcript", "this session has no transcript")
}
fn unreadable(_: io::Error) -> ApiError {
    ApiError::new(
        502,
        "transcript",
        "Could not read the session's transcript.",
    )
}

async fn scan(start: &Start, query: Query, turn: &Turn<'_>) -> Result<(Scan, bool)> {
    let (most, read) = if start.source.remote().is_some() {
        (REMOTE_BYTES, REMOTE_READ)
    } else {
        (LOCAL_BYTES, LOCAL_READ)
    };
    let mut at = start.end.saturating_sub(most);
    let complete = at == 0;
    let mut scan = Scan::new(&start.source, query, at);
    while at < start.end {
        turn.check()?;
        let to = (at + read).min(start.end);
        let bytes = start.source.range(at, to).await.map_err(unreadable)?;
        // A shorter file is another file.
        if bytes.len() as u64 != to - at {
            return Err(moved());
        }
        scan = tokio::task::spawn_blocking(move || {
            scan.feed(&bytes, at);
            scan
        })
        .await
        .map_err(|error| unreadable(io::Error::other(error)))?;
        at = to;
    }
    Ok((scan, complete))
}

impl Tailer {
    /// Give each result its live number, newest first, and keep its place for the jump.
    fn number(&mut self, start: &Start, scan: Scan) -> Vec<Value> {
        let shift = start.shift(&scan.parser);
        let place = |boundary: &Boundary| (boundary.offset, boundary.ordinal);
        let wanted: HashMap<_, usize> = scan
            .hits
            .iter()
            .enumerate()
            .map(|(index, hit)| (place(&hit.boundary), index))
            .collect();
        let mut known = vec![None; scan.hits.len()];
        // A page can have given a message its number before this scan found it.
        for (seq, boundary) in self.older.iter().chain(&self.timeline.offsets) {
            if let Some(index) = wanted.get(&place(boundary)) {
                known[*index] = Some(*seq);
            }
        }
        let mut results = Vec::with_capacity(scan.hits.len());
        for (hit, known) in scan.hits.into_iter().zip(known).rev() {
            let seq = known.unwrap_or(hit.seq + shift);
            if known.is_none() {
                self.remember(seq, hit.boundary);
            }
            let mut shown = hit.shown;
            shown["seq"] = seq.into();
            results.push(shown);
        }
        results
    }
    fn remember(&mut self, seq: i64, boundary: Boundary) {
        if self.timeline.offsets.contains_key(&seq) || self.older.contains_key(&seq) {
            return;
        }
        self.older.insert(seq, boundary);
        self.older_keys.push_back(seq);
        while self.older_keys.len() > PLACES {
            if let Some(old) = self.older_keys.pop_front() {
                self.older.remove(&old);
            }
        }
    }
    /// The messages around one message, for a page that does not have them.
    async fn around(&mut self, seq: i64) -> Result<Value> {
        let known = self.older.get(&seq);
        let known = known.or_else(|| self.timeline.offsets.get(&seq));
        let target = known.copied().ok_or_else(moved)?;
        let before = self.page(target, AROUND_BEFORE).await;
        let before = before.map_err(unreadable)?.unwrap_or_default();
        let first = before.first().map_or(target, |(_, boundary)| *boundary);
        let messages = self.window(first, target, seq).await?;
        let earliest = messages.first().map_or(seq, |(seq, _, _)| *seq);
        let mut shown = Vec::with_capacity(messages.len());
        for (seq, boundary, message) in messages {
            self.remember(seq, boundary);
            shown.push(message);
        }
        Ok(json!({
            "messages": shown,
            "seq": seq,
            "earliestSeq": earliest,
            "hasEarlier": earliest > 1 && (first.offset > 0 || first.ordinal > 0),
        }))
    }
    /// Read from `first` past `target`, with one parser so a tool call meets its result.
    async fn window(
        &mut self,
        first: Boundary,
        target: Boundary,
        seq: i64,
    ) -> Result<Vec<(i64, Boundary, Value)>> {
        let start = first.offset.saturating_sub(AROUND_LEAD);
        let mut parser = Timeline::new(self.source.agent, String::new());
        parser.skipping = start > 0;
        let mut at = start;
        let mut own = None;
        // The target's record always fits, and what follows gets one more read.
        let end = self.offset.min(target.end + AROUND_READ);
        while at < end
            && own.is_none_or(|own| parser.next <= own + AROUND_AFTER as i64 + AROUND_MORE)
        {
            let to = (at + AROUND_READ).min(end);
            let bytes = self.source.range(at, to).await.map_err(unreadable)?;
            if bytes.is_empty() {
                break;
            }
            let length = bytes.len() as u64;
            own = feed_past(&mut parser, &bytes, at, &target, own);
            at += length;
        }
        let shift = seq - own.ok_or_else(moved)?;
        self.older_ended.extend(std::mem::take(&mut parser.ended));
        let last = (seq + AROUND_AFTER as i64).min(self.timeline.next - 1);
        let mut messages = Vec::new();
        for mut message in std::mem::take(&mut parser.messages) {
            let Some(own) = message["seq"].as_i64() else {
                continue;
            };
            let Some(boundary) = parser.offsets.get(&own).copied() else {
                continue;
            };
            let precedes = (boundary.offset, boundary.ordinal) < (first.offset, first.ordinal);
            let seq = own + shift;
            if precedes || seq < 1 || seq > last {
                continue;
            }
            self.settle(&mut message);
            message["seq"] = seq.into();
            messages.push((seq, boundary, message));
        }
        Ok(messages)
    }
}
/// Feed until enough messages follow the target. Returns the parser's number of the target.
fn feed_past(
    parser: &mut Timeline,
    bytes: &[u8],
    start: u64,
    target: &Boundary,
    mut own: Option<i64>,
) -> Option<i64> {
    let mut at = start;
    for part in bytes.chunks(FEED) {
        let before = parser.next;
        parser.feed(part, at);
        at += part.len() as u64;
        own = own.or_else(|| {
            (before..parser.next).find(|seq| {
                let place = parser.offsets.get(seq);
                place.is_some_and(|place| same(place, target))
            })
        });
        if own.is_some_and(|own| parser.next > own + AROUND_AFTER as i64 + AROUND_MORE) {
            break;
        }
    }
    own
}

impl Store {
    /// `reader` is one open page. Its newer search ends its older one, and never that of
    /// another page or phone.
    pub async fn search(&self, s: &Session, text: &str, reader: &str) -> Result<Value> {
        let query = Query::new(text)?;
        reachable(s)?;
        if reader.len() > READER_CHARS {
            return Err(ApiError::new(400, "reader", "the reader name is too long"));
        }
        let (entry, usage) = self.tailer(s).ok_or_else(no_transcript)?;
        let turn = self.searches.take(Self::key(s), reader);
        let slot = self.searches.slots.acquire().await;
        let _slot = slot.map_err(|error| unreadable(io::Error::other(error)))?;
        turn.check()?;
        let start = {
            let mut tailer = entry.lock().await;
            tailer.refresh().await.map_err(unreadable)?;
            self.account(s, &usage, tailer.timeline.bytes());
            Start::of(&tailer)
        };
        let found = tokio::time::timeout(SCAN_TIME, scan(&start, query, &turn)).await;
        let (scan, complete) = found.map_err(|_| {
            ApiError::new(504, "late", "The search took too long and was stopped.")
        })??;
        let total = scan.total;
        let mut tailer = entry.lock().await;
        if tailer.inode != start.inode || tailer.offset < start.end {
            return Err(moved());
        }
        let results = tailer.number(&start, scan);
        Ok(json!({"results":results,"total":total,"complete":complete}))
    }
    pub async fn around(&self, s: &Session, seq: i64) -> Result<Value> {
        reachable(s)?;
        let (entry, usage) = self.tailer(s).ok_or_else(no_transcript)?;
        let mut tailer = entry.lock().await;
        tailer.refresh().await.map_err(unreadable)?;
        self.account(s, &usage, tailer.timeline.bytes());
        tailer.around(seq).await
    }
}

#[cfg(test)]
mod tests;
