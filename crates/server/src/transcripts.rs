//! One independently locked, append-only timeline per session.
use crate::{
    discovery::Session,
    transport::{Host, remote_path_expr},
};
use rc_troll_agents::{
    Agent, find,
    timeline::{self, Boundary, Timeline},
};
use rc_troll_core::l1_entities::{
    failure::{Failure, Kind},
    question::Open,
    turns::Turns,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
    sync::Mutex as AsyncMutex,
};

mod search;

const HALF_SECOND: Duration = Duration::from_millis(500);
const OUTPUT_LIMIT: u64 = 200_000;
const REMOTE_TAIL: u64 = 2_000_000;
const REMOTE_SEQ_BASE: i64 = 1_000_000;
/// The room one remote timeline has before the next rebuild's numbers start.
const REMOTE_SEQ_STRIDE: i64 = 1_000_000_000;

/// A fresh first number for a remote timeline read from the middle of a file. Each
/// rebuild starts above every earlier one, so a client's old position can never name
/// a different message. It falls outside the new range, and the client resets.
fn remote_seq_base() -> i64 {
    static REBUILDS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let rebuild = REBUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    REMOTE_SEQ_BASE + rebuild * REMOTE_SEQ_STRIDE
}
/// One remote poll reads at most this much, so a tailer far behind catches
/// up over several polls and never exceeds the subprocess output cap.
const REMOTE_POLL: u64 = 8_000_000;
/// The cached messages of one session. Older ones are paged from the file.
const TIMELINE_BYTES: usize = 64 * 1024 * 1024;
/// The cached messages of every session. The least recently used tailer is
/// dropped first and rebuilds from the transcript when selected again.
const STORE_BYTES: usize = 256 * 1024 * 1024;
/// A first local read can cover a whole transcript. Trim while reading, so
/// the cache never holds much more than its cap.
const TRIM_EVERY: u64 = 8 * 1024 * 1024;
/// How many windows `earlier()` reads back past records it had to skip.
const PAGE_ATTEMPTS: u32 = 4;
/// How far past its end a page looks for the results of its last tool calls.
const RESULTS_AHEAD: u64 = 1024 * 1024;
const UNREADABLE: &str = "Could not read the session's transcript.";

#[derive(Clone, PartialEq, Eq)]
struct Source {
    agent: &'static dyn Agent,
    path: String,
    host: String,
    ssh: String,
}
impl Source {
    fn remote(&self) -> Option<Host> {
        (!self.ssh.is_empty() && self.host != "Local").then(|| Host::remote(&self.host, &self.ssh))
    }
    async fn range(&self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        if end <= start {
            return Ok(Vec::new());
        }
        if let Some(host) = self.remote() {
            let path = remote_path_expr(&self.path);
            let command = format!("tail -c +{} {path} | head -c {}", start + 1, end - start);
            return remote(&host, &command).await;
        }
        let mut file = File::open(&self.path).await?;
        file.seek(SeekFrom::Start(start)).await?;
        let mut data = Vec::new();
        file.take(end - start).read_to_end(&mut data).await?;
        Ok(data)
    }
    /// Read a background task's output only when the transcript's path lands
    /// inside a trusted runtime directory. The transcript is untrusted input.
    async fn task_output(&self, path: &str, roots: &[PathBuf]) -> io::Result<Value> {
        let real = PathBuf::from(path)
            .canonicalize()
            .map_err(|_| io::Error::other("task output is missing"))?;
        let root = roots
            .iter()
            .find(|root| real.starts_with(root))
            .ok_or_else(|| io::Error::other("task output is outside the runtime folder"))?;
        let relative = real
            .strip_prefix(root)
            .map_err(|_| io::Error::other("task output is outside the runtime folder"))?;
        let mut file = tokio::fs::File::from_std(
            crate::safe_file::open(root, relative).map_err(io::Error::other)?,
        );
        let size = file.metadata().await?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(OUTPUT_LIMIT)))
            .await?;
        let mut data = Vec::new();
        file.take(OUTPUT_LIMIT).read_to_end(&mut data).await?;
        Ok(json!({"text":String::from_utf8_lossy(&data),"truncated":size>OUTPUT_LIMIT}))
    }
}

/// Why a remote task output could not be shown.
#[derive(Debug, PartialEq)]
enum TaskFailure {
    /// Outside every root, missing, or not a regular file. The caller hides it.
    Refused,
    /// The helper or the connection failed. The text is for the user.
    Failed(String),
}

/// Ask the remote rc-troll helper for the task output. The helper opens the
/// file one component at a time and reads size and bytes from one descriptor.
/// There is no shell fallback: a shell check followed by a read by name lets
/// a component change between the two.
async fn remote_task_output(
    host: &Host,
    host_name: &str,
    helper: &str,
    roots: &[PathBuf],
    path: &str,
) -> Result<Value, TaskFailure> {
    let roots: Vec<_> = roots.iter().map(|root| root.to_string_lossy()).collect();
    let request = json!({"roots":roots,"path":path,"tail":OUTPUT_LIMIT});
    let input = serde_json::to_vec(&request).expect("JSON value");
    let output = host
        .run(&[helper, "remote-files"], Some(&input), 30)
        .await
        .map_err(|_| TaskFailure::Failed(format!("{host_name} did not answer")))?;
    task_reply(host_name, &output)
}

/// ssh exits 255 for its own failures. Any other failure means the helper is
/// missing or predates task output reads: an old helper rejects the request
/// because it has no `root`.
fn task_reply(host_name: &str, output: &std::process::Output) -> Result<Value, TaskFailure> {
    if output.status.code() == Some(255) {
        return Err(TaskFailure::Failed(format!("{host_name} did not answer")));
    }
    if !output.status.success() {
        return Err(TaskFailure::Failed(format!(
            "Update the rc-troll helper on {host_name} to read task output."
        )));
    }
    let reply: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
        TaskFailure::Failed(format!("{host_name} returned invalid task output data"))
    })?;
    if reply["error"].is_string() {
        return Err(TaskFailure::Refused);
    }
    if !reply["text"].is_string() {
        return Err(TaskFailure::Failed(format!(
            "Update the rc-troll helper on {host_name} to read task output."
        )));
    }
    Ok(json!({"text":reply["text"],"truncated":reply["truncated"].as_bool().unwrap_or(false)}))
}
async fn remote(host: &Host, cmd: &str) -> io::Result<Vec<u8>> {
    let out = host.raw(cmd, None, 30).await.map_err(io::Error::other)?;
    if !out.status.success() {
        return Err(io::Error::other("remote transcript read failed"));
    }
    Ok(out.stdout)
}
fn split_header(data: &[u8]) -> io::Result<(u64, &[u8])> {
    let i = data
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| io::Error::other("missing transcript size"))?;
    let n = std::str::from_utf8(&data[..i])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| io::Error::other("invalid transcript size"))?;
    Ok((n, &data[i + 1..]))
}

struct Tailer {
    source: Source,
    timeline: Timeline,
    offset: u64,
    inode: Option<u64>,
    older: HashMap<i64, Boundary>,
    older_keys: VecDeque<i64>,
    /// How the tasks ended that the earlier pages tell about.
    older_ended: HashMap<String, Value>,
    /// The last read failed, so the messages can be old.
    failed: bool,
    next_poll: Option<Instant>,
    interval: Duration,
    busy: bool,
}

impl Tailer {
    fn new(source: Source, title: &str) -> Self {
        Self {
            timeline: Timeline::new(source.agent, title.into()),
            source,
            offset: 0,
            inode: None,
            older: HashMap::new(),
            older_keys: VecDeque::new(),
            older_ended: HashMap::new(),
            failed: false,
            next_poll: None,
            interval: HALF_SECOND,
            busy: false,
        }
    }
    fn reset(&mut self) {
        self.timeline = Timeline::new(self.source.agent, self.timeline.title.clone());
        self.older.clear();
        self.older_keys.clear();
        self.older_ended.clear();
        self.offset = 0;
    }
    async fn poll(&mut self, busy: bool, quiet: Duration, force: bool) {
        if !force && self.next_poll.is_some_and(|t| t > Instant::now()) && (!busy || self.busy) {
            return;
        }
        let before = self.offset;
        // A new session writes its transcript with its first message, so nothing is wrong before.
        self.failed = self
            .refresh()
            .await
            .is_err_and(|error| before > 0 || error.kind() != io::ErrorKind::NotFound);
        self.interval = if busy || before != self.offset {
            HALF_SECOND
        } else {
            (self.interval * 2).min(quiet)
        };
        self.next_poll = Some(Instant::now() + self.interval);
        self.busy = busy;
    }
    async fn refresh(&mut self) -> io::Result<()> {
        let result = match self.source.remote() {
            Some(host) => self.refresh_remote(&host).await,
            None => self.refresh_local().await,
        };
        self.timeline.trim_to(TIMELINE_BYTES);
        result
    }
    async fn refresh_local(&mut self) -> io::Result<()> {
        let mut file = File::open(&self.source.path).await?;
        let stat = file.metadata().await?;
        if self.inode != Some(stat.ino()) || stat.len() < self.offset {
            self.reset();
        }
        self.inode = Some(stat.ino());
        if self.offset == stat.len() {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset)).await?;
        let mut limited = file.take(stat.len() - self.offset);
        let mut chunk = vec![0u8; 128 * 1024];
        let mut since_trim = 0;
        loop {
            let n = limited.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            self.timeline.feed(&chunk[..n], self.offset);
            self.offset += n as u64;
            since_trim += n as u64;
            if since_trim >= TRIM_EVERY {
                self.timeline.trim_to(TIMELINE_BYTES);
                since_trim = 0;
            }
            tokio::task::yield_now().await;
        }
        Ok(())
    }
    async fn refresh_remote(&mut self, host: &Host) -> io::Result<()> {
        let path = remote_path_expr(&self.source.path);
        // Size, inode, and new bytes come from a single open file, even across
        // rotation. Bound the initial read and reserve space for earlier pages.
        let old = self.inode.unwrap_or(0);
        let script = format!(
            r#"
exec 3< "$1" || exit 1
metadata=$(stat -Lc '%i %s' /dev/fd/3 2>/dev/null || stat -Lf '%i %z' /dev/fd/3) || exit 1
set -- $metadata
ino=$1
size=$2
start={offset}
if [ "$ino" != '{old}' ] || [ "$size" -lt "$start" ]; then
    start=$((size > {REMOTE_TAIL} ? size - {REMOTE_TAIL} : 0))
fi
end=$((size - start > {REMOTE_POLL} ? start + {REMOTE_POLL} : size))
printf '%s\n%s\n%s\n' "$end" "$ino" "$start"
if [ "$end" -gt "$start" ]; then
    tail -c +$((start+1)) <&3 | head -c $((end-start))
fi"#,
            offset = self.offset
        );
        let command = format!("sh -c {} sh {path}", crate::transport::quote(&script));
        let out = remote(host, &command).await?;
        let (_size, rest) = split_header(&out)?;
        let (inode, rest) = split_header(rest)?;
        let (start, data) = split_header(rest)?;
        if self.inode != Some(inode) || start != self.offset {
            self.reset();
            if start > 0 {
                self.timeline.next = remote_seq_base();
            }
        }
        self.inode = Some(inode);
        self.timeline.feed(data, start);
        self.offset = start + data.len() as u64;
        Ok(())
    }
    /// Parse the window that ends at `boundary` and return its last `limit`
    /// messages, newest last. A window filled by skipped records yields no
    /// message, so step back a few windows before giving up.
    async fn page(
        &mut self,
        boundary: Boundary,
        limit: usize,
    ) -> io::Result<Option<Vec<(Value, Boundary)>>> {
        let chunk = if self.source.remote().is_some() {
            8_000_000
        } else {
            12_000_000
        };
        let mut end = if boundary.ordinal == 0 {
            boundary.offset
        } else {
            boundary.end
        };
        let mut start = boundary.offset.saturating_sub(chunk);
        let mut stop = Some(boundary);
        for _ in 0..PAGE_ATTEMPTS {
            let bytes = self.source.range(start, end).await?;
            let mut parser = Timeline::new(self.source.agent, String::new());
            // A window that starts past zero starts inside a record.
            parser.skipping = start > 0;
            parser.feed_until(&bytes, start, stop);
            let extra = parser.messages.len().saturating_sub(limit);
            parser.messages.drain(..extra);
            if parser.messages.iter().any(runs) {
                let ahead = self.source.range(end, end + RESULTS_AHEAD).await?;
                parser.feed_results(&ahead, end);
            }
            self.older_ended.extend(std::mem::take(&mut parser.ended));
            if !parser.messages.is_empty() || start == 0 {
                let messages = std::mem::take(&mut parser.messages);
                let selected = messages.into_iter().filter_map(|msg| {
                    let b = *parser.offsets.get(&msg["seq"].as_i64()?)?;
                    Some((msg, b))
                });
                return Ok(Some(selected.collect()));
            }
            // The next window ends where this one's first complete record
            // began. When that is one oversized record, end at `start`, so the
            // window never grows past one chunk.
            let first_line = bytes.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
            end = if first_line > timeline::MAX_RECORD {
                start
            } else {
                start + first_line as u64
            };
            start = start.saturating_sub(chunk);
            stop = None;
        }
        Ok(None)
    }
    /// A page knows only its own records, so a tool in it can look as if it still runs.
    fn settle(&self, message: &mut Value) {
        if !runs(message) {
            return;
        }
        let tool = &mut message["tool"];
        let known = match tool["taskId"].as_str() {
            Some(task) => {
                let ended = self.timeline.ended.get(task);
                ended.or_else(|| self.older_ended.get(task)).cloned()
            }
            None if self.timeline.waits_for(tool["id"].as_str().unwrap_or("")) => None,
            None => Some("unknown".into()),
        };
        if let Some(status) = known {
            tool["status"] = status;
        }
    }
    async fn earlier(&mut self, before: i64, limit: usize) -> io::Result<Value> {
        let empty = json!({"messages":[],"earliestSeq":before,"hasEarlier":false});
        let Some(boundary) = self
            .older
            .get(&before)
            .or_else(|| self.timeline.offsets.get(&before))
            .copied()
        else {
            return Ok(empty);
        };
        if before <= 1 || boundary.offset == 0 && boundary.ordinal == 0 {
            return Ok(empty);
        }
        let Some(selected) = self
            .page(boundary, limit.min((before - 1) as usize))
            .await?
        else {
            return Ok(empty);
        };
        let Some((_, first)) = selected.first() else {
            return Ok(empty);
        };
        let more = first.offset > 0 || first.ordinal > 0;
        let base = before - selected.len() as i64;
        let mut messages = Vec::new();
        for (i, (mut msg, boundary)) in selected.into_iter().enumerate() {
            let seq = base + i as i64;
            self.settle(&mut msg);
            msg["seq"] = seq.into();
            if self.older.insert(seq, boundary).is_none() {
                self.older_keys.push_back(seq);
            }
            messages.push(msg);
        }
        while self.older_keys.len() > 10_000 {
            if let Some(seq) = self.older_keys.pop_front() {
                self.older.remove(&seq);
            }
        }
        Ok(json!({"messages":messages,"earliestSeq":base,"hasEarlier":more}))
    }
}

fn runs(message: &Value) -> bool {
    message["kind"] == "tool" && message["tool"]["status"] == "running"
}

type SharedTailer = Arc<AsyncMutex<Tailer>>;
/// A tailer belongs to one (host, runtime, session) triple. The same identifier on two
/// machines, or under two runtimes, is two sessions, not one shared timeline.
type Key = (String, String, String);
/// Read without the tailer lock, so eviction never waits on a busy session.
#[derive(Default)]
struct Usage {
    bytes: AtomicUsize,
    last_used: AtomicU64,
}
struct Entry {
    source: Source,
    tailer: SharedTailer,
    usage: Arc<Usage>,
}
#[derive(Default)]
pub struct Store {
    sessions: Mutex<HashMap<Key, Entry>>,
    clock: AtomicU64,
    searches: search::Desk,
}
fn unreadable(_: io::Error) -> Failure {
    Failure::new(Kind::Broken, "transcript", UNREADABLE)
}
impl Store {
    fn key(s: &Session) -> Key {
        (s.host.clone(), s.runtime.clone(), s.session_id.clone())
    }
    fn tailer(&self, s: &Session) -> Option<(SharedTailer, Arc<Usage>)> {
        if s.transcript_path.is_empty() {
            return None;
        }
        let source = Source {
            path: s.transcript_path.clone(),
            agent: find(&s.runtime)?,
            host: s.host.clone(),
            ssh: s.ssh.clone(),
        };
        let key = Self::key(s);
        let tick = self.clock.fetch_add(1, Ordering::Relaxed) + 1;
        let mut entries = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries.get(&key)
            && entry.source == source
        {
            entry.usage.last_used.store(tick, Ordering::Relaxed);
            return Some((entry.tailer.clone(), entry.usage.clone()));
        }
        let tailer = Arc::new(AsyncMutex::new(Tailer::new(source.clone(), &s.title)));
        let usage = Arc::new(Usage::default());
        usage.last_used.store(tick, Ordering::Relaxed);
        let entry = Entry {
            source,
            tailer: tailer.clone(),
            usage: usage.clone(),
        };
        entries.insert(key, entry);
        Some((tailer, usage))
    }
    /// Record the session's new size, then drop least recently used tailers
    /// until every cache fits. The session being served is never dropped.
    fn account(&self, s: &Session, usage: &Usage, bytes: usize) {
        usage.bytes.store(bytes, Ordering::Relaxed);
        let current = Self::key(s);
        let mut entries = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut total: usize = entries
            .values()
            .map(|entry| entry.usage.bytes.load(Ordering::Relaxed))
            .sum();
        while total > STORE_BYTES {
            let Some(oldest) = entries
                .iter()
                .filter(|(key, _)| **key != current)
                .min_by_key(|(_, entry)| entry.usage.last_used.load(Ordering::Relaxed))
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = entries.remove(&oldest) {
                total = total.saturating_sub(entry.usage.bytes.load(Ordering::Relaxed));
            }
        }
    }
    pub fn prune(&self, live: &HashSet<Key>) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| live.contains(key));
    }
    pub async fn snapshot(
        &self,
        s: &Session,
        after: i64,
        since: i64,
        busy: bool,
        quiet: Duration,
        force: bool,
    ) -> Option<Value> {
        let (entry, usage) = self.tailer(s)?;
        let mut tailer = entry.lock().await;
        if tailer.timeline.title.is_empty() {
            tailer.timeline.title.clone_from(&s.title);
        }
        // Let discovery handle SSH retries. An offline selection can still
        // read the cached timeline without waiting on a new SSH connection.
        let online = s.connection != "offline";
        if online {
            tailer.poll(busy, quiet, force).await;
        }
        self.account(s, &usage, tailer.timeline.bytes());
        let mut view = tailer.timeline.snapshot(after, since);
        view["transcriptError"] = (online && tailer.failed).then_some(UNREADABLE).into();
        Some(view)
    }
    /// The open question as the transcript has it now, never from the cache.
    pub async fn question(&self, s: &Session) -> Result<Option<Open>, Failure> {
        let question = self.read(s, |timeline| timeline.question.clone()).await;
        Ok(question.map_err(unreadable)?.flatten())
    }
    /// The turns as the transcript has them now, and how long it has not grown. Nothing when
    /// the session has no transcript.
    pub async fn turns<Answer>(
        &self,
        s: &Session,
        look: impl FnOnce(&Turns, Duration) -> Answer + Send,
    ) -> Result<Option<Answer>, Failure> {
        let look = |timeline: &Timeline| look(&timeline.turns, timeline.quiet());
        match self.read(s, look).await {
            // A new session writes its transcript with its first message.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            read => read.map_err(unreadable),
        }
    }
    /// Read what is new, then look. Nothing when the session has no transcript.
    pub(crate) async fn read<Answer>(
        &self,
        s: &Session,
        look: impl FnOnce(&Timeline) -> Answer + Send,
    ) -> io::Result<Option<Answer>> {
        let Some((entry, usage)) = self.tailer(s) else {
            return Ok(None);
        };
        let mut tailer = entry.lock().await;
        tailer.refresh().await?;
        self.account(s, &usage, tailer.timeline.bytes());
        Ok(Some(look(&tailer.timeline)))
    }
    pub async fn earlier(&self, s: &Session, before: i64, limit: usize) -> Result<Value, Failure> {
        let (entry, usage) = self.tailer(s).ok_or_else(|| {
            Failure::new(
                Kind::Conflict,
                "transcript",
                "this session has no transcript",
            )
        })?;
        let mut tailer = entry.lock().await;
        let _ = tailer.refresh().await;
        self.account(s, &usage, tailer.timeline.bytes());
        let page = tailer.earlier(before, limit.clamp(1, 400)).await;
        page.map_err(unreadable)
    }
    pub async fn task_output(
        &self,
        s: &Session,
        id: &str,
        config: &crate::config::Config,
    ) -> Option<Value> {
        if id.is_empty()
            || id.len() > 64
            || !id
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return None;
        }
        let (entry, _) = self.tailer(s)?;
        let mut tailer = entry.lock().await;
        let _ = tailer.refresh().await;
        let path = Path::new(tailer.timeline.task_path(id)?);
        let filename = format!("{id}.output");
        if path.file_name()?.to_str() != Some(&filename)
            || path.parent()?.file_name()?.to_str() != Some("tasks")
        {
            return None;
        }
        let mut roots = task_roots(config, s);
        roots.extend(claude_task_root(s, path));
        let path = path.to_str()?.to_owned();
        let Some(host) = tailer.source.remote() else {
            return tailer.source.task_output(&path, &roots).await.ok();
        };
        drop(tailer);
        let remote = config.remote.iter().find(|r| r.name == s.host)?;
        let helper = format!("{}/bin/rc-troll", remote.state_dir.trim_end_matches('/'));
        match remote_task_output(&host, &s.host, &helper, &roots, &path).await {
            Ok(output) => Some(output),
            Err(TaskFailure::Refused) => None,
            // The route turns `None` into a 404. A failure the user can fix
            // is shown as the output text instead, never as a shell read.
            Err(TaskFailure::Failed(text)) => {
                Some(json!({"text":text,"truncated":false,"error":"remote"}))
            }
        }
    }
}

/// Background task output is readable only under the session workspace, the
/// runtime's own profile directory, or rc-troll's attachment store. A task id
/// and a parent named `tasks` are not authorization on their own.
fn task_roots(config: &crate::config::Config, s: &Session) -> Vec<PathBuf> {
    let usable = |path: &str| !path.is_empty() && path != "/" && path != "~" && path != "~/";
    let mut roots = Vec::new();
    if usable(&s.cwd) {
        roots.push(PathBuf::from(&s.cwd));
    }
    if usable(&s.config_dir) {
        roots.push(PathBuf::from(&s.config_dir));
    }
    if s.host == "Local" {
        roots.push(config.agents.state_dir.join("tasks"));
        roots.push(config.agents.state_dir.join("images"));
        roots
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .filter(|path| crate::safe_file::usable_root(path))
            .collect()
    } else {
        roots
    }
}

/// The part of a Claude Code task folder below the system's temporary folder:
/// `claude-UID/PROJECT/SESSION/tasks`. The path comes from an untrusted transcript, so only
/// this exact shape with the ID of this session counts.
fn claude_task_folder<'a>(s: &Session, output: &'a Path) -> Option<(&'a str, &'a Path)> {
    let folder = output.parent()?;
    let below = folder
        .strip_prefix("/private/tmp")
        .or_else(|_| folder.strip_prefix("/tmp"))
        .ok()?;
    let mut names = Vec::new();
    for component in below.components() {
        let std::path::Component::Normal(name) = component else {
            return None;
        };
        names.push(name.to_str()?);
    }
    let [owner, _project, session, "tasks"] = names[..] else {
        return None;
    };
    let uid = owner.strip_prefix("claude-")?;
    let numeric = !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit());
    (s.runtime == "claude" && numeric && !session.is_empty() && session == s.session_id)
        .then_some((uid, below))
}

/// Claude Code writes the output of background tasks outside its profile. Allow the folder of
/// this one session. On this machine it must also be a plain folder that this user owns,
/// because every user can write to the temporary folder.
fn claude_task_root(s: &Session, output: &Path) -> Option<PathBuf> {
    let (uid, below) = claude_task_folder(s, output)?;
    if s.host != "Local" {
        return output.parent().map(Path::to_path_buf);
    }
    // SAFETY: geteuid takes no arguments and returns the effective user ID.
    let user = unsafe { libc::geteuid() };
    if uid != user.to_string() {
        return None;
    }
    let base = Path::new("/tmp").canonicalize().ok()?;
    own_plain_folder(&base.join(below), user)
}

fn own_plain_folder(folder: &Path, user: u32) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let plain = folder.canonicalize().ok()? == folder;
    let owned = folder.metadata().ok()?.uid() == user;
    (plain && owned).then(|| folder.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_task_folder_of_this_claude_session_is_a_root() {
        let session = |runtime: &str| Session {
            session_id: "mine".into(),
            runtime: runtime.into(),
            host: "spark".into(),
            ..Default::default()
        };
        let root = |path: &str| claude_task_root(&session("claude"), Path::new(path));
        for base in ["/private/tmp", "/tmp"] {
            let folder = format!("{base}/claude-501/-work/mine/tasks");
            assert_eq!(root(&format!("{folder}/t1.output")), Some(folder.into()));
        }
        for path in [
            "/tmp/claude-501/-work/other/tasks/t1.output",
            "/tmp/claude-501/-work/mine/t1.output",
            "/tmp/claude-501/-work/mine/tasks/deep/t1.output",
            "/tmp/claude-501/a/b/mine/tasks/t1.output",
            "/tmp/claude-501/../mine/tasks/t1.output",
            "/tmp/claude-/-work/mine/tasks/t1.output",
            "/tmp/claude-me/-work/mine/tasks/t1.output",
            "/tmp/other/-work/mine/tasks/t1.output",
            "/var/tmp/claude-501/-work/mine/tasks/t1.output",
            "tmp/claude-501/-work/mine/tasks/t1.output",
        ] {
            assert_eq!(root(path), None, "{path}");
        }
        let path = Path::new("/tmp/claude-501/-work/mine/tasks/t1.output");
        assert_eq!(claude_task_root(&session("codex"), path), None);
        let mut unnamed = session("claude");
        unnamed.session_id.clear();
        assert_eq!(claude_task_root(&unnamed, path), None);
        let mut local = session("claude");
        local.host = "Local".into();
        let path = Path::new("/tmp/claude-4294967295/-work/mine/tasks/t1.output");
        assert_eq!(claude_task_root(&local, path), None, "another user");
    }

    #[test]
    fn a_task_folder_that_is_a_link_or_belongs_to_another_user_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(real.join("tasks")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // SAFETY: geteuid takes no arguments and returns the effective user ID.
        let user = unsafe { libc::geteuid() };
        let folder = real.join("tasks");
        assert_eq!(own_plain_folder(&folder, user), Some(folder.clone()));
        assert_eq!(own_plain_folder(&folder, user.wrapping_add(1)), None);
        assert_eq!(own_plain_folder(&link.join("tasks"), user), None);
        assert_eq!(own_plain_folder(&base.join("missing"), user), None);
    }

    /// A rebuilt remote timeline never reuses an earlier rebuild's numbers, so a client
    /// position from before the rebuild falls outside the new range and resets.
    #[test]
    fn each_remote_rebuild_starts_a_fresh_sequence_range() {
        let first = remote_seq_base();
        let second = remote_seq_base();
        assert!(second >= first + REMOTE_SEQ_STRIDE);
        assert!(first >= REMOTE_SEQ_BASE);
    }
    use std::io::Write;

    /// A message to a new session is on its way before the client writes the first record.
    #[tokio::test]
    async fn a_session_without_a_transcript_has_no_turns_and_no_error() {
        let path = std::env::temp_dir().join(format!("rct-turns-{:016x}", rand::random::<u64>()));
        let row = Session {
            runtime: "claude".into(),
            transcript_path: path.display().to_string(),
            host: "Local".into(),
            ..Session::default()
        };
        let store = Store::default();
        let step = || store.turns(&row, |turns, _| turns.step());
        assert_eq!(step().await.unwrap(), None);
        assert_eq!(store.question(&row).await.unwrap_err().code, "transcript");
        std::fs::write(&path, "{}\n").unwrap();
        assert_eq!(step().await.unwrap(), Some(0));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(step().await.unwrap_err().code, "transcript");
        std::fs::remove_dir(&path).unwrap();
    }

    #[test]
    fn codex_removes_only_image_wrappers_and_preserves_caption_references() {
        let mut timeline = Timeline::new(find("codex").unwrap(), String::new());
        let caption = "[Image #1] compare with [Image #2]\n<image name=example></image>";
        let record = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"<image name=[Image #1] path=\"/tmp/private.png\">"},
            {"type":"input_image","image_url":"data:image/png;base64,YQ=="},
            {"type":"input_text","text":"</image>"},
            {"type":"input_text","text":"<image name=[Image #2] path=\"/tmp/another image.jpg\">"},
            {"type":"input_image","image_url":"data:image/jpeg;base64,Yg=="},
            {"type":"input_text","text":"</image>"},
            {"type":"input_text","text":caption}
        ]}});
        timeline.feed(format!("{record}\n").as_bytes(), 0);
        let snapshot = timeline.snapshot(0, 0);
        let message = &snapshot["messages"][0];
        assert_eq!(message["text"], caption);
        assert_eq!(
            message["images"],
            json!(["data:image/png;base64,YQ==", "data:image/jpeg;base64,Yg=="])
        );
    }

    #[test]
    fn image_only_turns_survive_but_empty_and_injected_turns_do_not() {
        for codex in [false, true] {
            let mut timeline = Timeline::new(
                find(if codex { "codex" } else { "claude" }).unwrap(),
                String::new(),
            );
            let empty = if codex {
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[]}})
            } else {
                json!({"type":"user","message":{"content":[]}})
            };
            let mut data = format!("{empty}\n");
            for text in [
                "",
                "<image name=example>",
                if codex {
                    "<environment_context>"
                } else {
                    "<system-reminder>"
                },
            ] {
                let record = if codex {
                    json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
                        {"type":"input_text","text":text},
                        {"type":"input_image","image_url":"data:image/png;base64,YQ=="}
                    ]}})
                } else {
                    json!({"type":"user","message":{"content":[
                        {"type":"text","text":text},
                        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"YQ=="}}
                    ]}})
                };
                data.push_str(&format!("{record}\n"));
            }
            timeline.feed(data.as_bytes(), 0);
            let snapshot = timeline.snapshot(0, 0);
            assert_eq!(snapshot["nextSeq"], 2);
            assert_eq!(snapshot["messages"][0]["text"], "");
            assert_eq!(
                snapshot["messages"][0]["images"][0],
                "data:image/png;base64,YQ=="
            );
            assert_eq!(snapshot["messages"][1]["text"], "<image name=example>");
        }
    }

    #[tokio::test]
    async fn offline_selection_reads_cache_until_reconnected() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let mut session = Session {
            session_id: "saved".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            transcript_path: file.path().to_str().unwrap().into(),
            ..Session::default()
        };
        let record =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"saved"}]}});
        writeln!(file, "{record}").unwrap();
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 1);
        writeln!(file, "{record}").unwrap();
        session.connection = "offline".into();
        let cached = store
            .snapshot(&session, 0, 0, true, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(cached["nextSeq"], 1);
        session.connection = "connected".into();
        let fresh = store
            .snapshot(&session, 0, 0, true, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(fresh["nextSeq"], 2);
    }

    #[tokio::test]
    async fn a_new_stream_refreshes_a_cached_transcript_at_once() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let session = Session {
            session_id: "saved".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            transcript_path: file.path().to_str().unwrap().into(),
            ..Session::default()
        };
        let record =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"saved"}]}});
        writeln!(file, "{record}").unwrap();
        let store = Store::default();
        let quiet = Duration::from_secs(30);
        let first = store
            .snapshot(&session, 0, 0, false, quiet, false)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 1);
        writeln!(file, "{record}").unwrap();
        let cached = store
            .snapshot(&session, 0, 0, false, quiet, false)
            .await
            .unwrap();
        assert_eq!(cached["nextSeq"], 1);
        let fresh = store
            .snapshot(&session, 0, 0, false, quiet, true)
            .await
            .unwrap();
        assert_eq!(fresh["nextSeq"], 2);
    }

    fn background_transcript(path: &Path, task: &str, output: &Path) -> String {
        let text = format!(
            "{}\n{}\n",
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":format!("call-{task}"),"name":"Bash",
                 "input":{"command":"sleep 1","run_in_background":true}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":format!("call-{task}"),
                 "content":format!(
                    "Command running in background with ID: {task}. Output is being written to: {}.",
                    output.display())}]}})
        );
        std::fs::write(path, &text).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn task_output_is_limited_to_trusted_runtime_folders() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let tasks = work.join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let allowed = tasks.join("t1.output");
        std::fs::write(&allowed, b"hello").unwrap();
        let transcript = dir.path().join("allowed.jsonl");
        let transcript = background_transcript(&transcript, "t1", &allowed);
        let session = Session {
            session_id: "allowed".into(),
            host: "Local".into(),
            runtime: "claude".into(),
            cwd: work.to_string_lossy().into_owned(),
            transcript_path: transcript,
            ..Default::default()
        };
        let mut config = crate::config::Config::default();
        config.agents.state_dir = dir.path().join("state");
        let store = Store::default();
        let found = store.task_output(&session, "t1", &config).await.unwrap();
        assert_eq!(found["text"], "hello");

        // The same shape outside every trusted folder is refused.
        let outside = dir.path().join("outside/tasks");
        std::fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("t2.output");
        std::fs::write(&secret, b"private").unwrap();
        let transcript = dir.path().join("outside.jsonl");
        let transcript = background_transcript(&transcript, "t2", &secret);
        let session = Session {
            session_id: "outside".into(),
            host: "Local".into(),
            runtime: "claude".into(),
            cwd: dir.path().join("work").to_string_lossy().into_owned(),
            transcript_path: transcript,
            ..Default::default()
        };
        assert!(store.task_output(&session, "t2", &config).await.is_none());
    }

    #[tokio::test]
    async fn partial_append_and_history_within_a_single_record() {
        let path =
            std::env::temp_dir().join(format!("rc-transcript-{}.jsonl", rand::random::<u64>()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut blocks = Vec::new();
        for i in 0..802 {
            blocks.push(json!({"type":"tool_use","id":format!("call{i}"),"name":"Read","input":{"file_path":"sample.txt"}}));
        }
        let record = json!({"type":"assistant","message":{"content":blocks}});
        write!(file, "{record}").unwrap();
        let session = Session {
            session_id: "history".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            transcript_path: path.to_str().unwrap().into(),
            ..Session::default()
        };
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 0);
        writeln!(file).unwrap();
        let latest = store
            .snapshot(&session, 0, 0, true, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(latest["earliestSeq"], 3);
        assert_eq!(latest["nextSeq"], 802);
        let earlier = store.earlier(&session, 3, 10).await.unwrap();
        assert_eq!(earlier["messages"][0]["tool"]["id"], "call0");
        assert_eq!(earlier["messages"][1]["tool"]["id"], "call1");
        assert_eq!(earlier["hasEarlier"], false);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    fn helper(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        crate::test_program::write_program(&path, &format!("#!/bin/sh\n{body}\n"));
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn remote_task_output_asks_the_helper_and_never_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let roots = &[PathBuf::from("/srv/work")];
        let path = "/srv/work/tasks/t1.output";
        let read = |helper: String| async move {
            remote_task_output(&Host::Local, "spark", &helper, roots, path).await
        };
        // The helper receives the roots, the path and the tail size on stdin.
        let log = dir.path().join("request.json");
        let current = helper(
            dir.path(),
            "current",
            &format!(
                "[ \"$1\" = remote-files ] || exit 9\ncat > '{}'\nprintf '%s' '{{\"text\":\"done\",\"truncated\":true,\"size\":9}}'",
                log.display()
            ),
        );
        let found = read(current).await.unwrap();
        assert_eq!(found, json!({"text":"done","truncated":true}));
        let request: Value = serde_json::from_slice(&std::fs::read(&log).unwrap()).unwrap();
        assert_eq!(
            request,
            json!({"roots":["/srv/work"],"path":path,"tail":OUTPUT_LIMIT})
        );
        // An old helper fails on the missing `root`. The user is told to update it.
        let old = helper(
            dir.path(),
            "old",
            "cat >/dev/null\necho 'invalid file request' >&2\nexit 1",
        );
        let update = "Update the rc-troll helper on spark to read task output.";
        assert_eq!(read(old).await, Err(TaskFailure::Failed(update.into())));
        let missing = dir.path().join("absent").to_string_lossy().into_owned();
        assert!(matches!(read(missing).await, Err(TaskFailure::Failed(_))));
        let refused = helper(
            dir.path(),
            "refused",
            "cat >/dev/null\nprintf '{\"error\":\"outside\"}'",
        );
        assert_eq!(read(refused).await, Err(TaskFailure::Refused));
        let unreachable = helper(dir.path(), "ssh-failed", "cat >/dev/null\nexit 255");
        assert_eq!(
            read(unreachable).await,
            Err(TaskFailure::Failed("spark did not answer".into()))
        );
    }

    fn line(text: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"user","timestamp":"t","message":{"role":"user","content":text}})
        )
    }

    fn session_for(path: &Path, id: &str) -> Session {
        Session {
            session_id: id.into(),
            host: "Local".into(),
            runtime: "claude".into(),
            transcript_path: path.to_string_lossy().into_owned(),
            ..Session::default()
        }
    }

    #[tokio::test]
    async fn the_store_drops_the_least_recently_used_tailer_past_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        // Each session caches about 48 MiB: under the per-session cap, so six
        // of them exceed the store budget.
        let text = "z".repeat(1_000_000);
        let body: String = (0..48).map(|_| line(&text)).collect();
        let store = Store::default();
        let mut sessions = Vec::new();
        for index in 0..6 {
            let path = dir.path().join(format!("s{index}.jsonl"));
            std::fs::write(&path, &body).unwrap();
            let session = session_for(&path, &format!("s{index}"));
            store
                .snapshot(&session, 0, 0, false, Duration::ZERO, false)
                .await
                .unwrap();
            sessions.push(session);
        }
        let held = |store: &Store| {
            let entries = store.sessions.lock().unwrap();
            let total: usize = entries
                .values()
                .map(|e| e.usage.bytes.load(Ordering::Relaxed))
                .sum();
            (
                entries.len(),
                total,
                entries.contains_key(&Store::key(&sessions[0])),
            )
        };
        let (count, total, first) = held(&store);
        assert!(total <= STORE_BYTES, "{total}");
        assert!(count < 6 && !first, "{count} {first}");
        // The evicted session rebuilds on its next selection and still pages.
        let again = store
            .snapshot(&sessions[0], 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(again["nextSeq"], 48);
        let page = store.earlier(&sessions[0], 3, 10).await.unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 2);
        assert!(held(&store).1 <= STORE_BYTES);
    }

    #[tokio::test]
    async fn one_session_keeps_its_newest_messages_under_its_cap() {
        let dir = tempfile::tempdir().unwrap();
        let text = "q".repeat(1_000_000);
        let body: String = (0..100).map(|_| line(&text)).collect();
        let path = dir.path().join("long.jsonl");
        std::fs::write(&path, &body).unwrap();
        let session = session_for(&path, "long");
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 100);
        assert_eq!(first["hasEarlier"], true);
        let earliest = first["earliestSeq"].as_i64().unwrap();
        assert!(earliest > 1);
        // Each page reads one bounded window, so walk back until the start.
        let mut before = earliest;
        while before > 1 {
            let page = store.earlier(&session, before, 400).await.unwrap();
            let next = page["earliestSeq"].as_i64().unwrap();
            assert!(next < before, "paging stalled at {before}");
            assert_eq!(page["hasEarlier"], next > 1);
            before = next;
        }
        assert_eq!(before, 1);
    }

    fn record(role: &str, block: Value) -> String {
        let record = json!({"type":role,"timestamp":"t","message":{"role":role,"content":[block]}});
        format!("{record}\n")
    }
    fn call(id: &str, background: bool) -> String {
        record(
            "assistant",
            json!({"type":"tool_use","id":id,"name":"Bash",
                "input":{"command":"made up","run_in_background":background}}),
        )
    }
    fn result(id: &str, text: &str, failed: bool) -> String {
        record(
            "user",
            json!({"type":"tool_result","tool_use_id":id,"content":text,"is_error":failed}),
        )
    }
    fn launched(task: &str) -> String {
        let text = format!(
            "Command running in background with ID: {task}. Output is being written to: /tmp/{task}.output."
        );
        call(task, true) + &result(task, &text, false)
    }
    fn notice(task: &str) -> String {
        line(&format!(
            "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n</task-notification>"
        ))
    }
    fn statuses(page: &Value) -> Vec<&str> {
        let messages = page["messages"].as_array().unwrap();
        let tools = messages.iter().filter(|message| message["kind"] == "tool");
        tools
            .map(|message| message["tool"]["status"].as_str().unwrap())
            .collect()
    }

    /// A page ends before the records that tell how its last tools ended.
    #[tokio::test]
    async fn an_earlier_page_shows_how_its_tools_ended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tools.jsonl");
        let many: String = (0..900).map(|index| line(&format!("m{index}"))).collect();
        let body = [
            launched("ended"),
            launched("lives"),
            call("first", false),
            call("lost", false),
            call("second", false),
            result("first", "no", true),
            result("second", "yes", false),
            many,
            notice("ended"),
        ];
        std::fs::write(&path, body.concat()).unwrap();
        let session = session_for(&path, "tools");
        let store = Store::default();
        store
            .snapshot(&session, 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        // The page ends between two calls that ran side by side.
        let page = store.earlier(&session, 5, 10).await.unwrap();
        // The live timeline still waits for the lost result, so that call can really run.
        assert_eq!(statuses(&page), ["ok", "running", "error", "running"]);
        assert_eq!(page["messages"].as_array().unwrap().len(), 4);
        assert_eq!(page["earliestSeq"], 1);
    }

    /// A conversation on another machine starts in the middle of the file, so only the pages
    /// read since then know the older notices.
    #[tokio::test]
    async fn a_page_remembers_the_tasks_that_ended_in_a_newer_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tail.jsonl");
        let old = launched("ended") + &launched("lives") + &call("lost", false) + &line("a");
        let middle = notice("ended") + &line("b");
        let tail = line("c");
        std::fs::write(&path, [&*old, &middle, &tail].concat()).unwrap();
        let source = Source {
            agent: find("claude").unwrap(),
            path: path.to_string_lossy().into_owned(),
            host: "Local".into(),
            ssh: String::new(),
        };
        let mut tailer = Tailer::new(source, "");
        tailer.timeline.next = 1000;
        tailer
            .timeline
            .feed(tail.as_bytes(), (old.len() + middle.len()) as u64);
        let newer = tailer.earlier(1000, 1).await.unwrap();
        assert_eq!(newer["messages"][0]["text"], "b");
        let older = tailer.earlier(999, 10).await.unwrap();
        assert_eq!(statuses(&older), ["ok", "running", "unknown"]);
    }

    /// An empty answer would look like the start of the conversation.
    #[tokio::test]
    async fn a_failed_read_is_an_error_and_not_an_empty_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.jsonl");
        let session = session_for(&path, "gone");
        let store = Store::default();
        let look = || store.snapshot(&session, 0, 0, true, Duration::ZERO, true);
        assert!(look().await.unwrap()["transcriptError"].is_null(), "new");
        let body: String = (0..900).map(|index| line(&format!("m{index}"))).collect();
        std::fs::write(&path, &body).unwrap();
        assert!(look().await.unwrap()["transcriptError"].is_null());
        std::fs::remove_file(&path).unwrap();
        let failed = look().await.unwrap();
        assert_eq!(failed["transcriptError"], UNREADABLE);
        assert_eq!(failed["nextSeq"], 900, "the cached messages stay");
        let before = failed["earliestSeq"].as_i64().unwrap();
        let error = store.earlier(&session, before, 10).await.unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            ("transcript", UNREADABLE)
        );
        std::fs::write(&path, &body).unwrap();
        assert!(look().await.unwrap()["transcriptError"].is_null());
    }

    #[tokio::test]
    async fn paging_steps_past_an_oversized_record() {
        let dir = tempfile::tempdir().unwrap();
        let huge = format!(
            "{}\n",
            json!({"type":"user","message":{"role":"user","content":"huge"},"pad":"p".repeat(20_000_000)})
        );
        let mut body = line("oldest");
        body.push_str(&huge);
        for index in 0..900 {
            body.push_str(&line(&format!("m{index}")));
        }
        let path = dir.path().join("paged.jsonl");
        std::fs::write(&path, &body).unwrap();
        let session = session_for(&path, "paged");
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO, false)
            .await
            .unwrap();
        // "oldest" is seq 1, the oversized record has none, m0 is seq 2.
        assert_eq!(first["nextSeq"], 901);
        let page = store.earlier(&session, 2, 10).await.unwrap();
        assert_eq!(page["messages"][0]["text"], "oldest");
        assert_eq!(page["hasEarlier"], false);
    }
}
