//! One independently locked, append-only timeline per session.
mod parser;
mod tools;

use crate::{
    discovery::Session,
    transport::{Host, remote_path_expr},
};
use parser::{Boundary, Timeline};
use serde_json::{Value, json};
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

const HALF_SECOND: Duration = Duration::from_millis(500);
const OUTPUT_LIMIT: u64 = 200_000;
const REMOTE_TAIL: u64 = 2_000_000;
const REMOTE_SEQ_BASE: i64 = 1_000_000;

#[derive(Clone, PartialEq, Eq)]
struct Source {
    codex: bool,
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
        let (size, data) = if let Some(host) = self.remote() {
            let mut checks = String::new();
            for root in roots {
                let root = remote_path_expr(&root.to_string_lossy());
                checks.push_str(&format!("case \"$real\" in {root}/*) ok=1;; esac\n"));
            }
            let script = format!(
                r#"f=$1
d=$(dirname -- "$f") || exit 3
b=$(basename -- "$f") || exit 3
r=$(cd -- "$d" && pwd -P) || exit 3
real="$r/$b"
[ -f "$real" ] && [ ! -L "$real" ] || exit 4
ok=0
{checks}
[ "$ok" = 1 ] || {{ echo outside; exit 0; }}
size=$(wc -c < "$real") || exit 5
printf '%s\n' "$size"
tail -c {OUTPUT_LIMIT} "$real"
"#
            );
            let out = host
                .run(&["sh", "-c", &script, "sh", path], None, 30)
                .await
                .map_err(io::Error::other)?;
            if !out.status.success() {
                return Err(io::Error::other("remote task output is not available"));
            }
            if out.stdout.starts_with(b"outside") {
                return Err(io::Error::other(
                    "task output is outside the runtime folder",
                ));
            }
            let (header, data) = split_header(&out.stdout)?;
            (header, data.to_vec())
        } else {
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
            (size, data)
        };
        Ok(json!({"text":String::from_utf8_lossy(&data),"truncated":size>OUTPUT_LIMIT}))
    }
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
    next_poll: Option<Instant>,
    interval: Duration,
    busy: bool,
}

impl Tailer {
    fn new(source: Source, title: &str) -> Self {
        Self {
            timeline: Timeline::new(source.codex, title.into()),
            source,
            offset: 0,
            inode: None,
            older: HashMap::new(),
            older_keys: VecDeque::new(),
            next_poll: None,
            interval: HALF_SECOND,
            busy: false,
        }
    }
    fn reset(&mut self) {
        self.timeline = Timeline::new(self.source.codex, self.timeline.title.clone());
        self.older.clear();
        self.older_keys.clear();
        self.offset = 0;
    }
    async fn poll(&mut self, busy: bool, quiet: Duration) {
        if self.next_poll.is_some_and(|t| t > Instant::now()) && (!busy || self.busy) {
            return;
        }
        let before = self.offset;
        let _ = self.refresh().await;
        self.interval = if busy || before != self.offset {
            HALF_SECOND
        } else {
            (self.interval * 2).min(quiet)
        };
        self.next_poll = Some(Instant::now() + self.interval);
        self.busy = busy;
    }
    async fn refresh(&mut self) -> io::Result<()> {
        if let Some(host) = self.source.remote() {
            return self.refresh_remote(&host).await;
        }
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
        loop {
            let n = limited.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            self.timeline.feed(&chunk[..n], self.offset);
            self.offset += n as u64;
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
printf '%s\n%s\n%s\n' "$size" "$ino" "$start"
if [ "$size" -gt "$start" ]; then
    tail -c +$((start+1)) <&3 | head -c $((size-start))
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
                self.timeline.next = REMOTE_SEQ_BASE;
            }
        }
        self.inode = Some(inode);
        self.timeline.feed(data, start);
        self.offset = start + data.len() as u64;
        Ok(())
    }
    async fn earlier(&mut self, before: i64, limit: usize) -> Value {
        let empty = json!({"messages":[],"earliestSeq":before,"hasEarlier":false});
        let Some(boundary) = self
            .older
            .get(&before)
            .or_else(|| self.timeline.offsets.get(&before))
            .copied()
        else {
            return empty;
        };
        if before <= 1 || boundary.offset == 0 && boundary.ordinal == 0 {
            return empty;
        }
        let end = if boundary.ordinal == 0 {
            boundary.offset
        } else {
            boundary.end
        };
        let chunk = if self.source.remote().is_some() {
            8_000_000
        } else {
            12_000_000
        };
        let start = boundary.offset.saturating_sub(chunk);
        let Ok(bytes) = self.source.range(start, end).await else {
            return empty;
        };
        let mut parser = Timeline::new(self.source.codex, String::new());
        parser.feed_until(&bytes, start, Some(boundary));
        let mut selected: Vec<_> = parser
            .messages
            .into_iter()
            .filter_map(|msg| {
                let b = *parser.offsets.get(&msg["seq"].as_i64()?)?;
                Some((msg, b))
            })
            .rev()
            .take(limit.min((before - 1) as usize))
            .collect();
        selected.reverse();
        let Some((_, first)) = selected.first() else {
            return empty;
        };
        let more = first.offset > 0 || first.ordinal > 0;
        let base = before - selected.len() as i64;
        let mut messages = Vec::new();
        for (i, (mut msg, boundary)) in selected.into_iter().enumerate() {
            let seq = base + i as i64;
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
        json!({"messages":messages,"earliestSeq":base,"hasEarlier":more})
    }
}

type SharedTailer = Arc<AsyncMutex<Tailer>>;
/// A tailer belongs to one (host, session) pair. The same identifier on two
/// machines is two sessions, not one shared timeline.
type Key = (String, String);
#[derive(Default)]
pub struct Store {
    sessions: Mutex<HashMap<Key, (Source, SharedTailer)>>,
}
impl Store {
    fn key(s: &Session) -> Key {
        (s.host.clone(), s.session_id.clone())
    }
    fn tailer(&self, s: &Session) -> Option<SharedTailer> {
        if s.transcript_path.is_empty() {
            return None;
        }
        let source = Source {
            path: s.transcript_path.clone(),
            codex: s.runtime == "codex",
            host: s.host.clone(),
            ssh: s.ssh.clone(),
        };
        let key = Self::key(s);
        let mut entries = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((old, tailer)) = entries.get(&key)
            && old == &source
        {
            return Some(tailer.clone());
        }
        let tailer = Arc::new(AsyncMutex::new(Tailer::new(source.clone(), &s.title)));
        entries.insert(key, (source, tailer.clone()));
        Some(tailer)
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
    ) -> Option<Value> {
        let entry = self.tailer(s)?;
        let mut tailer = entry.lock().await;
        if tailer.timeline.title.is_empty() {
            tailer.timeline.title.clone_from(&s.title);
        }
        // Let discovery handle SSH retries. An offline selection can still
        // read the cached timeline without waiting on a new SSH connection.
        if s.connection != "offline" {
            tailer.poll(busy, quiet).await;
        }
        Some(tailer.timeline.snapshot(after, since))
    }
    pub async fn earlier(&self, s: &Session, before: i64, limit: usize) -> Option<Value> {
        let entry = self.tailer(s)?;
        let mut tailer = entry.lock().await;
        let _ = tailer.refresh().await;
        Some(tailer.earlier(before, limit.clamp(1, 400)).await)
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
        let entry = self.tailer(s)?;
        let mut tailer = entry.lock().await;
        let _ = tailer.refresh().await;
        let path = Path::new(tailer.timeline.task_path(id)?);
        let filename = format!("{id}.output");
        if path.file_name()?.to_str() != Some(&filename)
            || path.parent()?.file_name()?.to_str() != Some("tasks")
        {
            return None;
        }
        let roots = task_roots(config, s);
        tailer.source.task_output(path.to_str()?, &roots).await.ok()
    }
}

/// Background task output is readable only under the session workspace, the
/// runtime's own profile directory, or rc-troll's attachment store. A task id
/// and a parent named `tasks` are not authorization on their own.
fn task_roots(config: &crate::config::Config, s: &Session) -> Vec<PathBuf> {
    let usable = |path: &str| !path.is_empty() && path != "/" && path != "~";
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
            .filter(|path| path != Path::new("/"))
            .collect()
    } else {
        roots
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn codex_removes_only_image_wrappers_and_preserves_caption_references() {
        let mut timeline = Timeline::new(true, String::new());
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
            let mut timeline = Timeline::new(codex, String::new());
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
            host: "Local".into(),
            transcript_path: file.path().to_str().unwrap().into(),
            ..Session::default()
        };
        let record =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"saved"}]}});
        writeln!(file, "{record}").unwrap();
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 1);
        writeln!(file, "{record}").unwrap();
        session.connection = "offline".into();
        let cached = store
            .snapshot(&session, 0, 0, true, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(cached["nextSeq"], 1);
        session.connection = "connected".into();
        let fresh = store
            .snapshot(&session, 0, 0, true, Duration::ZERO)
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
            host: "Local".into(),
            transcript_path: path.to_str().unwrap().into(),
            ..Session::default()
        };
        let store = Store::default();
        let first = store
            .snapshot(&session, 0, 0, false, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(first["nextSeq"], 0);
        writeln!(file).unwrap();
        let latest = store
            .snapshot(&session, 0, 0, true, Duration::ZERO)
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
}
