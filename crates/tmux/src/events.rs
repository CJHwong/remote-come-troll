use crate::model::{Entry, Process, belongs};
use rc_troll_session::{Event, Official, Position, State};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The record a sidebar press appends, so the menu bar panel clears the same row.
pub const ACKNOWLEDGED: &str = "Acknowledged";

/// Append one acknowledgement to this host's history for today.
///
/// `attention` is the covered position, `<file name>:<offset>`. The panel compares
/// it with the position of the last ask, so a later ask still shows as unread.
pub fn acknowledge(root: &Path, host: &str, session: &str, attention: &str) -> io::Result<()> {
    let now = epoch_seconds();
    let line = acknowledgement(session, attention, now)?;
    let hosts = root.join("hosts");
    // The hook picks the same file, so a clear never comes before the reply that it covers.
    let day = rc_troll_hooks::log_day(&hosts, host, now)?;
    let path = hosts.join(format!("{host}-{day}.jsonl"));
    // One write call keeps the line whole beside concurrent hook appends.
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?
        .write_all(line.as_bytes())
}

fn acknowledgement(session: &str, attention: &str, now: i64) -> io::Result<String> {
    let (file, offset) = rc_troll_session::marker_parts(attention)
        .ok_or_else(|| io::Error::other(format!("Invalid attention position: {attention}")))?;
    let record = serde_json::json!({
        "ts": now,
        "event": ACKNOWLEDGED,
        "session": session,
        "file": file,
        "offset": offset,
    });
    Ok(format!("{record}\n"))
}

fn epoch_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// One session of this machine. The shared reducer owns every rule about its state, so the
/// sidebar, the menu and the web console cannot disagree.
#[derive(Default)]
struct Tracked {
    session: rc_troll_session::Session,
    sequence: u64,
    /// When the last subagent of a finished turn stopped. The wait starts there.
    rested: i64,
}

impl Tracked {
    fn attention(&self) -> String {
        let position = self.session.ask_position.as_ref();
        position.map_or_else(String::new, |p| format!("{}:{}", p.file, p.offset))
    }

    /// `seen` is the tmux marker of the pane. It covers every ask up to its position.
    fn acknowledged(&self, seen: &str) -> bool {
        let Some(ask) = self.session.ask_position.as_ref() else {
            return true;
        };
        let shared = self.session.acknowledged.as_ref();
        shared.is_some_and(|end| end.covers(ask.parts()))
            || rc_troll_session::marker_parts(seen).is_some_and(|end| end >= ask.parts())
    }

    fn needs_since(&self) -> i64 {
        self.session.asked.max(self.rested)
    }

    fn state(&self, official: Option<(Official, i64)>, now: i64) -> &'static str {
        if self.session.position.is_none() {
            return "";
        }
        if let Some((status, published)) = official
            && (rc_troll_session::supersedes(published, self.session.phase_time())
                || status.outlives(published, now.saturating_mul(1000), &self.session))
        {
            return status.phase(&self.session).label();
        }
        // A permission reminder can arrive without a request, so it leaves the state alone.
        if !self.session.blocking.is_empty() {
            return State::Waiting.label();
        }
        if self.session.busy_at(now) {
            return State::Running.label();
        }
        self.session.state.label()
    }

    /// The background tasks that run while the agent does not.
    fn tasks(&self, official: Option<(Official, i64)>) -> u32 {
        official.map_or(self.session.tasks, |(status, published)| {
            status.tasks(&self.session, published)
        })
    }

    /// The status that Claude Code publishes for this process, and its time in milliseconds.
    fn official(&self, identifier: &str) -> Option<(Official, i64)> {
        let pid = self.session.pid?;
        if self.session.agent != "claude" {
            return None;
        }
        let home = if self.session.agent_home.is_empty() {
            Path::new(&std::env::var_os("HOME")?).join(".claude")
        } else {
            PathBuf::from(&self.session.agent_home)
        };
        let text = fs::read(home.join(format!("sessions/{pid}.json"))).ok()?;
        let published: Published = serde_json::from_slice(&text).ok()?;
        (published.session_id == identifier)
            .then(|| Some((Official::parse(&published.status)?, published.since)))?
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Published {
    #[serde(rename = "sessionId")]
    session_id: String,
    status: String,
    #[serde(rename = "statusUpdatedAt")]
    since: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Agent {
    pub agent: String,
    pub session_id: String,
    pub pid: u32,
    pub start: String,
    pub state: String,
    pub updated: f64,
    pub cwd: String,
    pub profile: String,
    pub completion: String,
    pub launch: crate::commands::Launch,
}

/// How far one day was read. The size includes a last line without its end.
#[derive(Clone, Copy)]
struct Cursor {
    inode: u64,
    offset: u64,
    size: u64,
}

pub struct Reader {
    root: PathBuf,
    host: String,
    cursors: HashMap<PathBuf, Cursor>,
    sessions: HashMap<String, Tracked>,
    sequence: u64,
}

impl Reader {
    pub fn new(root: PathBuf, host: String) -> Self {
        Self {
            root,
            host,
            cursors: HashMap::new(),
            sessions: HashMap::new(),
            sequence: 0,
        }
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        let directory = match fs::read_dir(self.root.join("hosts")) {
            Ok(directory) => directory,
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(failure) => return Err(failure),
        };
        let mut files = Vec::new();
        for entry in directory {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(&format!("{}-", self.host))
                && name.ends_with(".jsonl")
                && name.len() == self.host.len() + 17
            {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            if self.read_file(path)? {
                return self.refresh();
            }
        }
        Ok(())
    }

    fn read_file(&mut self, path: PathBuf) -> io::Result<bool> {
        // Most days never change again, and a look at the size is cheaper than an open.
        let metadata = fs::metadata(&path)?;
        let known = self.cursors.get(&path).copied();
        let same = |cursor: Cursor| cursor.inode == metadata.ino() && cursor.size == metadata.len();
        if known.is_some_and(same) {
            return Ok(false);
        }
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        let mut offset = known.map_or(0, |cursor| cursor.offset);
        if known.is_some_and(|cursor| cursor.inode != metadata.ino()) || metadata.len() < offset {
            self.cursors.clear();
            self.sessions.clear();
            return Ok(true);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let count = reader.read_until(b'\n', &mut line)?;
            if count == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += count as u64;
            if let Ok(record) = serde_json::from_slice::<Event>(&line) {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                self.apply(
                    record,
                    Position {
                        file: file.into_owned(),
                        offset,
                    },
                );
            }
        }
        // A line can arrive after this size was taken. The next look then reads from `offset`.
        let cursor = Cursor {
            inode: metadata.ino(),
            offset,
            size: metadata.len(),
        };
        self.cursors.insert(path, cursor);
        Ok(false)
    }

    fn apply(&mut self, record: Event, position: Position) {
        let Some(identifier) = record.session.clone() else {
            return;
        };
        let tracked = self.sessions.entry(identifier).or_default();
        // A clear is not agent activity, so it does not choose which session owns the pane.
        if record.event != ACKNOWLEDGED {
            self.sequence += 1;
            tracked.sequence = self.sequence;
        }
        let now = record.ts;
        let worked = tracked.session.busy_at(now);
        let child = record.agent_id.as_ref().is_some_and(|id| !id.is_empty());
        tracked.session.apply(record, position);
        if child && worked && !tracked.session.busy_at(now) {
            tracked.rested = now;
        }
    }

    pub fn agents(
        &self,
        entries: &[Entry],
        processes: &HashMap<u32, Process>,
    ) -> HashMap<String, Agent> {
        let now = epoch_seconds();
        let mut agents = HashMap::new();
        for entry in entries {
            let record = self
                .sessions
                .iter()
                .filter(|(_, record)| {
                    record.session.pane == entry.pane
                        && valid(&record.session, entry.root_pid, processes)
                })
                .max_by_key(|(_, record)| record.sequence);
            if let Some((identifier, record)) = record {
                agents.insert(
                    entry.pane.clone(),
                    Agent {
                        agent: record.session.agent.clone(),
                        session_id: identifier.clone(),
                        pid: process_id(&record.session),
                        start: record
                            .session
                            .started
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                        state: record.state(record.official(identifier), now).into(),
                        updated: record.session.last as f64,
                        cwd: record.session.cwd.clone(),
                        profile: String::new(),
                        completion: record.attention(),
                        launch: Default::default(),
                    },
                );
            }
        }
        agents
    }

    pub fn decorate(&self, entries: &mut [Entry], processes: &HashMap<u32, Process>) {
        let now = epoch_seconds();
        for entry in entries {
            let record = self
                .sessions
                .iter()
                .filter(|(_, record)| {
                    record.session.pane == entry.pane
                        && valid(&record.session, entry.root_pid, processes)
                })
                .max_by_key(|(_, record)| record.sequence);
            if let Some((identifier, record)) = record {
                let official = record.official(identifier);
                entry.session = identifier.clone();
                entry.state = record.state(official, now).into();
                entry.completion = record.attention();
                entry.attention = record.attention();
                entry.unread = matches!(entry.state.as_str(), "done" | "waiting")
                    && !record.acknowledged(&entry.seen);
                if entry.unread {
                    entry.waited = waited(record.needs_since(), now);
                }
                if entry.state == "done" && !entry.unread {
                    entry.state = "idle".into();
                }
                // The count of a working agent is old, and its sign is the same without it.
                if entry.state != "working" {
                    entry.tasks = record.tasks(official);
                }
            }
        }
    }
}

fn process_id(session: &rc_troll_session::Session) -> u32 {
    session
        .pid
        .and_then(|pid| u32::try_from(pid).ok())
        .unwrap_or_default()
}

fn valid(
    session: &rc_troll_session::Session,
    root: u32,
    processes: &HashMap<u32, Process>,
) -> bool {
    let pid = process_id(session);
    let Some(process) = processes.get(&pid) else {
        return false;
    };
    (session.started.is_empty() || rc_troll_session::same_start(&session.started, &process.started))
        && belongs(pid, root, processes)
}

/// Blank under a minute: a label in seconds would redraw the sidebar all the time.
fn waited(since: i64, now: i64) -> String {
    let seconds = now - since;
    if since <= 0 || seconds < 60 {
        return String::new();
    }
    rc_troll_session::duration(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn history_is_incremental_handles_partial_lines_and_excludes_other_hosts() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("rc-troll-rust-{}-{stamp}", std::process::id()));
        fs::create_dir_all(root.join("hosts")).expect("test directory");
        let path = root.join("hosts/test-2026-11-03.jsonl");
        fs::write(&path, b"{\"session\":\"s\",\"ts\":1,\"event\":\"UserPromptSubmit\"}\n{broken}\n{\"session\":\"s\",\"ts\":1,\"event\":").expect("test history");
        fs::write(
            root.join("hosts/test-other-2026-11-03.jsonl"),
            b"{\"session\":\"foreign\",\"event\":\"Stop\"}\n",
        )
        .expect("foreign history");
        let mut reader = Reader::new(root.clone(), "test".into());
        reader.refresh().expect("initial read");
        assert_eq!(reader.sessions.len(), 1);
        assert_eq!(reader.sessions["s"].session.state.label(), "working");
        let previous = reader.sequence;
        reader.refresh().expect("unchanged read");
        assert_eq!(reader.sequence, previous);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("history file")
            .write_all(b"\"Stop\"}\n")
            .expect("complete line");
        reader.refresh().expect("incremental read");
        assert_eq!(reader.sessions["s"].session.state.label(), "done");
        fs::write(
            &path,
            b"{\"session\":\"replacement\",\"ts\":1,\"event\":\"SessionStart\"}\n",
        )
        .expect("rotation");
        reader.refresh().expect("rotated read");
        assert!(!reader.sessions.contains_key("s"));
        assert_eq!(reader.sessions["replacement"].session.state.label(), "idle");
        fs::remove_dir_all(root).expect("test cleanup");
    }

    /// Every sidebar session asks several times a second, and most days never change again.
    #[test]
    fn an_unchanged_day_is_not_opened_again() {
        use std::os::unix::fs::PermissionsExt;
        let folder = format!("rc-troll-days-{}", std::process::id());
        let root = std::env::temp_dir().join(folder);
        fs::create_dir_all(root.join("hosts")).expect("test directory");
        let old = root.join("hosts/test-2026-11-03.jsonl");
        let partial = b"{\"session\":\"s\",\"ts\":1,\"event\":\"Stop\"}\n{\"session\":";
        fs::write(&old, partial).expect("old day");
        let mut reader = Reader::new(root.clone(), "test".into());
        reader.refresh().expect("initial read");
        fs::set_permissions(&old, fs::Permissions::from_mode(0o000)).expect("closed file");
        let today = root.join("hosts/test-2026-11-04.jsonl");
        let line = b"{\"session\":\"t\",\"ts\":2,\"event\":\"Stop\"}\n";
        fs::write(today, line).expect("new day");
        reader.refresh().expect("a read of the new day only");
        assert_eq!(reader.sessions.len(), 2);
        fs::remove_dir_all(root).expect("test cleanup");
    }

    #[test]
    fn a_sidebar_acknowledgement_leaves_the_session_as_it_was() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("rc-troll-ack-{}-{stamp}", std::process::id()));
        fs::create_dir_all(root.join("hosts")).expect("test directory");
        let day = rc_troll_hooks::log_day(&root, "test", epoch_seconds()).expect("local day");
        let path = root.join(format!("hosts/test-{day}.jsonl"));
        fs::write(
            &path,
            b"{\"session\":\"s\",\"ts\":1,\"event\":\"PermissionRequest\"}\n",
        )
        .expect("test history");
        let mut reader = Reader::new(root.clone(), "test".into());
        reader.refresh().expect("initial read");
        let attention = reader.sessions["s"].attention();
        let sequence = reader.sequence;
        acknowledge(&root, "test", "s", &attention).expect("acknowledgement");
        reader.refresh().expect("acknowledged read");
        assert_eq!(reader.sessions["s"].session.state.label(), "waiting");
        assert_eq!(reader.sessions["s"].attention(), attention);
        assert!(reader.sessions["s"].acknowledged(""));
        assert_eq!(reader.sequence, sequence);
        let written = fs::read_to_string(&path).expect("history");
        let line = written.lines().last().expect("acknowledgement line");
        let record: serde_json::Value = serde_json::from_str(line).expect("valid json");
        let (file, offset) = attention.rsplit_once(':').expect("position");
        assert_eq!(record["event"], ACKNOWLEDGED);
        assert_eq!(record["session"], "s");
        assert_eq!(record["file"], file);
        assert_eq!(record["offset"], offset.parse::<u64>().expect("offset"));
        assert!(record["ts"].is_i64());
        fs::remove_dir_all(root).expect("test cleanup");
    }

    #[test]
    fn an_acknowledgement_refuses_a_position_without_an_offset() {
        assert!(acknowledgement("s", "test-2026-12-07.jsonl", 1).is_err());
        assert!(acknowledgement("s", "test-2026-12-07.jsonl:x", 1).is_err());
    }

    /// Apply one record of the session `parent`, at the next place of one file.
    fn put(reader: &mut Reader, mut record: serde_json::Value) {
        record["session"] = "parent".into();
        let offset = reader.sequence + 1;
        let file = "day".into();
        reader.apply(
            serde_json::from_value(record).expect("a record"),
            Position { file, offset },
        );
    }

    fn event(reader: &mut Reader, kind: &str, ts: i64, pid: u32, child: Option<&str>) {
        put(
            reader,
            json!({"event":kind,"ts":ts,"agent_pid":pid,"agent_id":child}),
        );
    }

    fn reader() -> Reader {
        Reader::new(PathBuf::new(), "test".into())
    }

    fn parent(reader: &Reader) -> &Tracked {
        &reader.sessions["parent"]
    }

    fn process(started: &str) -> HashMap<u32, Process> {
        let process = Process {
            parent: 11,
            group: 12,
            foreground: 12,
            started: started.into(),
            command: String::new(),
        };
        HashMap::from([(12, process)])
    }

    #[test]
    fn stale_process_and_codex_failure_are_not_reported_as_working() {
        let mut record = rc_troll_session::Session::default();
        record.pid = Some(12);
        record.started = "old".into();
        assert!(!valid(&record, 11, &process("new")));
        let mut reader = reader();
        for event in ["UserPromptSubmit", "SessionEnd"] {
            put(&mut reader, json!({"event":event,"agent":"codex","ts":1}));
        }
        assert_eq!(parent(&reader).state(None, 1), "failed");
    }

    /// One session opened in a second pane for a moment. Only a session start carries the
    /// process start time, so the first pane reports again without one.
    #[test]
    fn a_session_opened_twice_keeps_the_status_of_the_pane_that_stays() {
        let mut reader = reader();
        for (event, pid, pane, start) in [
            ("SessionStart", 12, "%1", Some("first")),
            ("UserPromptSubmit", 12, "%1", None),
            ("SessionStart", 13, "%2", Some("second")),
            ("PostToolUse", 12, "%1", None),
            ("SessionEnd", 13, "%2", None),
            ("PostToolUse", 12, "%1", None),
        ] {
            put(
                &mut reader,
                json!({"event":event,"agent":"claude","agent_pid":pid,"agent_start":start,"tmux":pane,"ts":1}),
            );
        }
        let session = &parent(&reader).session;
        assert_eq!((session.pid, session.pane.as_str()), (Some(12), "%1"));
        assert!(valid(session, 11, &process("first")));
        // A start time that belongs to the same process still rejects a reused pid.
        put(
            &mut reader,
            json!({"event":"SessionStart","agent_pid":12,"agent_start":"first","ts":1}),
        );
        assert!(!valid(&parent(&reader).session, 11, &process("reused")));
    }

    #[test]
    fn finished_parent_stays_working_until_children_stop() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 1, 7, None);
        event(&mut reader, "SubagentStart", 2, 7, Some("child"));
        event(&mut reader, "Stop", 3, 7, None);
        assert_eq!(parent(&reader).state(None, 4), "working");
        event(&mut reader, "SubagentStop", 5, 7, Some("child"));
        assert_eq!(parent(&reader).state(None, 5), "done");
        assert_eq!(parent(&reader).needs_since(), 5, "the wait starts here");
        assert_eq!(parent(&reader).attention(), "day:3", "the menu asks here");
        assert!(!parent(&reader).acknowledged("day:2"));
        assert!(parent(&reader).acknowledged("day:3"));
    }

    #[test]
    fn a_marker_or_a_shared_clear_covers_each_ask_up_to_its_place() {
        let mut reader = reader();
        put(
            &mut reader,
            json!({"event":"UserPromptSubmit","ts":1,"turn":"a"}),
        );
        put(&mut reader, json!({"event":"Stop","ts":2,"turn":"a"}));
        assert!(!parent(&reader).acknowledged(""));
        assert!(parent(&reader).acknowledged("day:9"), "a later marker");
        // Claude Code reminds after a minute. The menu does not ask again for it.
        put(
            &mut reader,
            json!({"event":"Notification","ts":62,"turn":"a"}),
        );
        assert!(parent(&reader).acknowledged("day:2"), "only a reminder");
        let sequence = reader.sequence;
        put(
            &mut reader,
            json!({"event":ACKNOWLEDGED,"ts":70,"file":"day","offset":2}),
        );
        assert!(
            parent(&reader).acknowledged(""),
            "cleared in another sidebar"
        );
        assert_eq!(reader.sequence, sequence);
        put(&mut reader, json!({"event":"Stop","ts":80,"turn":"b"}));
        assert!(!parent(&reader).acknowledged("day:3"), "a new reply");
    }

    #[test]
    fn the_status_of_claude_code_counts_when_it_is_later_than_the_hooks() {
        let mut reader = reader();
        put(&mut reader, json!({"event":"UserPromptSubmit","ts":100}));
        let idle = |published| Some((Official::Idle, published));
        assert_eq!(parent(&reader).state(idle(100_500), 101), "working");
        assert_eq!(
            parent(&reader).state(idle(140_000), 141),
            "idle",
            "interrupted"
        );
        put(&mut reader, json!({"event":"Stop","ts":200,"tasks":1}));
        let shell = Some((Official::Shell, 200_300));
        assert_eq!(parent(&reader).state(shell, 201), "done");
        assert_eq!(parent(&reader).tasks(shell), 1);
        assert_eq!(
            parent(&reader).state(idle(260_000), 261),
            "done",
            "still unread"
        );
        assert_eq!(parent(&reader).tasks(idle(260_000)), 0, "the shell ended");
        assert_eq!(parent(&reader).tasks(None), 1);
    }

    #[test]
    fn an_open_prompt_of_a_background_agent_survives_a_later_turn() {
        let mut reader = reader();
        put(&mut reader, json!({"event":"Stop","ts":100,"tasks":2}));
        let prompt = Some((Official::Waiting, 90_000));
        assert_eq!(parent(&reader).state(prompt, 110), "waiting");
        assert_eq!(parent(&reader).state(None, 110), "done");
        put(&mut reader, json!({"event":"UserPromptSubmit","ts":120}));
        assert_eq!(parent(&reader).state(prompt, 120), "waiting", "still open");
        assert_eq!(parent(&reader).state(prompt, 130), "waiting");
        let answered = Some((Official::Busy, 131_000));
        assert_eq!(parent(&reader).state(answered, 131), "working");
    }

    #[test]
    fn a_permission_notification_stays_yellow_until_the_tool_continues() {
        let mut reader = reader();
        event(&mut reader, "PreToolUse", 1, 7, None);
        put(
            &mut reader,
            json!({"event":"Notification","ts":1,"agent_pid":7,"notification_type":"permission_prompt"}),
        );
        assert_eq!(parent(&reader).state(None, 2), "waiting");
        event(&mut reader, "PostToolUse", 3, 7, None);
        assert_eq!(parent(&reader).state(None, 4), "working");
    }

    #[test]
    fn codex_question_keeps_one_attention_marker_across_background_tools() {
        let mut reader = reader();
        let ask = "request_user_input_async";
        for (offset, kind, tool, phase, marker) in [
            (1, "PreToolUse", ask, "waiting", 1),
            (2, "PostToolUse", ask, "waiting", 1),
            (3, "PreToolUse", "Bash", "waiting", 1),
            (4, "PostToolUse", "Bash", "waiting", 1),
            // Work asks for nothing, so the marker stays at the last question.
            (5, "UserPromptSubmit", "", "working", 1),
            (6, "PreToolUse", ask, "waiting", 6),
            (7, "Stop", "", "done", 7),
        ] {
            put(
                &mut reader,
                json!({"event":kind,"ts":offset,"agent":"codex","agent_pid":9,"tool":tool}),
            );
            assert_eq!(parent(&reader).state(None, 10), phase);
            assert_eq!(parent(&reader).attention(), format!("day:{marker}"));
        }
    }

    #[test]
    fn a_codex_question_call_with_two_questions_stays_waiting_after_one_answer() {
        let mut reader = reader();
        put(
            &mut reader,
            json!({"event":"PreToolUse","ts":1,"agent":"codex","agent_pid":9,
                "tool":"request_user_input_async","questions":2}),
        );
        event(&mut reader, "PostToolUse", 2, 9, None);
        event(&mut reader, "UserPromptSubmit", 3, 9, None);
        assert_eq!(parent(&reader).state(None, 4), "waiting");
        event(&mut reader, "UserPromptSubmit", 4, 9, None);
        assert_eq!(parent(&reader).state(None, 5), "working");
    }

    #[test]
    fn a_waiting_label_rounds_like_the_menu_and_starts_at_a_minute() {
        for (seconds, label) in [
            (0, ""),
            (59, ""),
            (60, "1m"),
            (100, "2m"),
            (59 * 60, "59m"),
            (100 * 60, "2h"),
            (24 * 60 * 60, "1d"),
        ] {
            assert_eq!(waited(1000, 1000 + seconds), label);
        }
        assert_eq!(waited(0, 5000), "", "a record without a time");
        assert_eq!(waited(5000, 1000), "", "a clock that moved back");
    }

    #[test]
    fn the_wait_starts_when_the_agent_stops_or_asks() {
        let mut reader = reader();
        let send = |reader: &mut Reader, kind: &str, ts: i64| {
            put(
                reader,
                json!({"event":kind,"ts":ts,"agent_pid":7,"turn":"a"}),
            );
            parent(reader).needs_since()
        };
        send(&mut reader, "UserPromptSubmit", 100);
        assert_eq!(send(&mut reader, "Stop", 200), 200);
        assert_eq!(
            send(&mut reader, "Notification", 260),
            200,
            "a reminder is not a new wait"
        );
        assert_eq!(
            send(&mut reader, "Stop", 300),
            300,
            "a turn without a prompt ended"
        );
        send(&mut reader, "UserPromptSubmit", 400);
        assert_eq!(send(&mut reader, "PermissionRequest", 500), 500);
    }

    #[test]
    fn the_wait_starts_at_the_last_child_of_a_finished_parent() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 100, 7, None);
        event(&mut reader, "SubagentStart", 101, 7, Some("child"));
        event(&mut reader, "Stop", 200, 7, None);
        event(&mut reader, "SubagentStop", 350, 7, Some("child"));
        assert_eq!(parent(&reader).needs_since(), 350);
    }

    #[test]
    fn a_new_process_forgets_children_that_never_stopped() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 100, 7, None);
        event(&mut reader, "SubagentStart", 101, 7, Some("lost"));
        event(&mut reader, "StopFailure", 102, 7, None);
        event(&mut reader, "UserPromptSubmit", 900, 8, None);
        event(&mut reader, "Stop", 910, 8, None);
        assert_eq!(parent(&reader).state(None, 910), "done");
    }

    #[test]
    fn a_start_two_hours_older_than_the_parent_work_stops_counting() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 1000, 7, None);
        event(&mut reader, "SubagentStart", 1001, 7, Some("gone"));
        event(&mut reader, "Stop", 1010, 7, None);
        assert_eq!(parent(&reader).state(None, 1010), "working");
        event(&mut reader, "UserPromptSubmit", 9000, 7, None);
        event(&mut reader, "Stop", 9010, 7, None);
        assert_eq!(parent(&reader).state(None, 9010), "done");
    }

    #[test]
    fn a_renewed_teammate_survives_compaction_and_still_counts() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 1000, 7, None);
        event(&mut reader, "SubagentStart", 1001, 7, Some("mate"));
        event(&mut reader, "SubagentStop", 7000, 7, Some("mate"));
        event(&mut reader, "SubagentStart", 7000, 7, Some("mate"));
        event(&mut reader, "SessionStart", 7100, 7, None);
        event(&mut reader, "Stop", 9000, 7, None);
        assert_eq!(parent(&reader).state(None, 9000), "working");
    }

    #[test]
    fn a_lost_start_under_a_quiet_parent_stops_counting_on_the_clock() {
        let mut reader = reader();
        event(&mut reader, "UserPromptSubmit", 1000, 7, None);
        event(&mut reader, "SubagentStart", 1001, 7, Some("cancelled"));
        event(&mut reader, "Stop", 1038, 7, None);
        let limit = 1001 + rc_troll_session::SUBAGENT_TTL_SECONDS;
        assert_eq!(parent(&reader).state(None, limit - 1), "working");
        assert_eq!(parent(&reader).state(None, limit), "done");
    }
}
