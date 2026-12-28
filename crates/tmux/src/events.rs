use crate::model::{Entry, Process, belongs};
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
    let line = acknowledgement(session, attention, epoch_seconds())?;
    let path = root
        .join("hosts")
        .join(format!("{host}-{}.jsonl", local_day()?));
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

/// The local date, the same day the hook gets from `date +%Y-%m-%d`.
fn local_day() -> io::Result<String> {
    let now = epoch_seconds() as libc::time_t;
    // SAFETY: libc::tm is plain data, and localtime_r overwrites the zeroed value.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: parts is writable storage for one tm and now is a valid time_t.
    if unsafe { libc::localtime_r(&now, &mut parts) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(format!(
        "{:04}-{:02}-{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday
    ))
}

#[derive(Default, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub event: String,
    pub session: Option<String>,
    pub agent_id: Option<String>,
    pub agent: Option<String>,
    pub tool: Option<String>,
    pub questions: Option<u32>,
    pub notification_type: Option<String>,
    pub turn: Option<String>,
    pub agent_pid: Option<u32>,
    pub agent_start: Option<String>,
    pub tmux: Option<String>,
    pub cwd: Option<String>,
    #[serde(default)]
    pub ts: f64,
    #[serde(skip)]
    pub position: String,
}

/// Seconds a subagent start counts with no stop, on the parent clock.
///
/// A subagent sends nothing between its start and its stop, and a cancelled one
/// sends no stop at all. Without a limit, one lost stop keeps the row working for
/// the life of the session. A teammate starts again on every message, so each
/// start renews it. The menu bar panel uses the same limit.
const CHILD_LIMIT: f64 = rc_troll_session::SUBAGENT_TTL_SECONDS as f64;

#[derive(Default)]
struct Session {
    pane: String,
    agent: String,
    pid: u32,
    started: String,
    phase: Option<rc_troll_session::State>,
    questions: rc_troll_session::Questions,
    /// Running subagents by id, with the time of the latest start.
    children: HashMap<String, f64>,
    sequence: u64,
    cwd: String,
    updated: f64,
    completion: String,
    attention: String,
    /// When the agent last stopped or asked. A later reminder does not move it.
    needs_since: f64,
}

impl Session {
    fn child(&mut self, event: &str, child: String, ts: f64, completion: &str) {
        if event == "SubagentStart" {
            self.children.insert(child, ts);
            return;
        }
        if event != "SubagentStop" {
            return;
        }
        self.children.remove(&child);
        // The sidebar acknowledges the last child's completion. The menu keeps the parent's Stop position.
        if self.children.is_empty() && self.phase == Some(rc_troll_session::State::Idle) {
            self.completion = completion.into();
            self.attention = completion.into();
            self.needs_since = ts;
        }
    }

    /// Forget every start older than the limit, measured from the newest parent
    /// event. The completion stays at the last Stop: no later moment finished it.
    fn forget_stale_children(&mut self) {
        let updated = self.updated;
        self.children
            .retain(|_, started| updated - *started < CHILD_LIMIT);
    }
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

pub struct Reader {
    root: PathBuf,
    host: String,
    cursors: HashMap<PathBuf, (u64, u64)>,
    sessions: HashMap<String, Session>,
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
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        let (inode, mut offset) = self
            .cursors
            .get(&path)
            .copied()
            .unwrap_or((metadata.ino(), 0));
        if inode != metadata.ino() || metadata.len() < offset {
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
            if let Ok(mut record) = serde_json::from_slice::<Record>(&line) {
                record.position = format!(
                    "{}:{offset}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                self.apply(record);
            }
        }
        self.cursors.insert(path, (metadata.ino(), offset));
        Ok(false)
    }

    pub fn apply(&mut self, record: Record) {
        let Some(identifier) = record.session else {
            return;
        };
        // A sidebar press is not agent activity. Folding it in would move the
        // attention position past the ask it covers and make the row unread again.
        if record.event == ACKNOWLEDGED {
            return;
        }
        self.sequence += 1;
        let session = self.sessions.entry(identifier).or_default();
        session.sequence = self.sequence;
        if let Some(child) = record.agent_id {
            session.child(&record.event, child, record.ts, &record.position);
            return;
        }
        session.updated = session.updated.max(record.ts);
        session.forget_stale_children();
        if let Some(cwd) = record.cwd {
            session.cwd = cwd;
        }
        if let Some(agent) = record.agent {
            session.agent = agent;
        }
        if let Some(pane) = record.tmux {
            session.pane = pane;
        }
        if let Some(pid) = record.agent_pid {
            // A subagent runs inside its parent process, so it ends with it. A
            // cancelled or crashed one never sends a stop.
            if pid != 0 && session.pid != pid {
                session.children.clear();
                session.questions = rc_troll_session::Questions::default();
                // Only a session start carries the start time. The old one belongs to
                // the other process and would reject this one as a reused pid.
                session.started.clear();
            }
            session.pid = pid;
        }
        if let Some(started) = record.agent_start {
            session.started = started.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        let opened = session.questions.update(
            &session.agent,
            &record.event,
            record.tool.as_deref(),
            record.turn.as_deref(),
            record.questions.unwrap_or(1),
        );
        if opened || !session.questions.pending() || record.event == "PermissionRequest" {
            session.attention = record.position;
        }
        if record.event == "Stop" {
            session.completion.clone_from(&session.attention);
        }
        let previous = session.phase.unwrap_or_default();
        let prompt = record.event == "Notification"
            && matches!(
                record.notification_type.as_deref(),
                Some("permission_prompt" | "sandbox_request" | "dialog_open" | "worker_request")
            );
        let next = if prompt || session.questions.pending() {
            rc_troll_session::State::Waiting
        } else {
            previous.after(&record.event, &session.agent, session.phase.is_some())
        };
        if opened || next != previous || record.event == "Stop" {
            session.needs_since = record.ts;
        }
        if next != previous || record.event == "SessionStart" {
            session.phase = Some(next);
        }
    }

    pub fn agents(
        &self,
        entries: &[Entry],
        processes: &HashMap<u32, Process>,
    ) -> HashMap<String, Agent> {
        let now = epoch_seconds() as f64;
        let mut agents = HashMap::new();
        for entry in entries {
            let record = self
                .sessions
                .iter()
                .filter(|(_, record)| {
                    record.pane == entry.pane && valid(record, entry.root_pid, processes)
                })
                .max_by_key(|(_, record)| record.sequence);
            if let Some((identifier, record)) = record {
                agents.insert(
                    entry.pane.clone(),
                    Agent {
                        agent: record.agent.clone(),
                        session_id: identifier.clone(),
                        pid: record.pid,
                        start: record.started.clone(),
                        state: state(record, false, now).into(),
                        updated: record.updated,
                        cwd: record.cwd.clone(),
                        profile: String::new(),
                        completion: record.completion.clone(),
                        launch: Default::default(),
                    },
                );
            }
        }
        agents
    }

    pub fn decorate(&self, entries: &mut [Entry], processes: &HashMap<u32, Process>) {
        let now = epoch_seconds() as f64;
        for entry in entries {
            let record = self
                .sessions
                .iter()
                .filter(|(_, record)| {
                    record.pane == entry.pane && valid(record, entry.root_pid, processes)
                })
                .max_by_key(|(_, record)| record.sequence);
            if let Some((identifier, record)) = record {
                entry.session = identifier.clone();
                entry.state = state(record, false, now).into();
                entry.completion = record.completion.clone();
                entry.attention = record.attention.clone();
                entry.unread = matches!(entry.state.as_str(), "done" | "waiting")
                    && !record.attention.is_empty()
                    // tmux marks this exact pane token as seen. Stored menu receipts cover a range.
                    && entry.seen != record.attention;
                if entry.unread {
                    entry.waited = waited(record.needs_since, now);
                }
                if entry.state == "done" && !entry.unread {
                    entry.state = "idle".into();
                }
            }
        }
    }
}

fn valid(record: &Session, root: u32, processes: &HashMap<u32, Process>) -> bool {
    let Some(process) = processes.get(&record.pid) else {
        return false;
    };
    (record.started.is_empty() || record.started == process.started)
        && belongs(record.pid, root, processes)
}

/// Blank under a minute: a label in seconds would redraw the sidebar all the time.
fn waited(since: f64, now: f64) -> String {
    let seconds = (now - since) as i64;
    if since <= 0.0 || seconds < 60 {
        return String::new();
    }
    rc_troll_session::duration(seconds)
}

/// `now` is the wall clock. A cancelled subagent under a parent that went quiet
/// sends no record that could expire its start, so only the clock can.
fn state(record: &Session, active: bool, now: f64) -> &str {
    let running = |started: &f64| now - started < CHILD_LIMIT;
    match record.phase.map_or("", |phase| phase.label()) {
        "done" if record.children.values().any(running) => "working",
        "done" if active => "idle",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        fs::write(&path, b"{\"session\":\"s\",\"event\":\"UserPromptSubmit\"}\n{broken}\n{\"session\":\"s\",\"event\":").expect("test history");
        fs::write(
            root.join("hosts/test-other-2026-11-03.jsonl"),
            b"{\"session\":\"foreign\",\"event\":\"Stop\"}\n",
        )
        .expect("foreign history");
        let mut reader = Reader::new(root.clone(), "test".into());
        reader.refresh().expect("initial read");
        assert_eq!(reader.sessions.len(), 1);
        assert_eq!(reader.sessions["s"].phase.unwrap().label(), "working");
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
        assert_eq!(reader.sessions["s"].phase.unwrap().label(), "done");
        fs::write(
            &path,
            b"{\"session\":\"replacement\",\"event\":\"SessionStart\"}\n",
        )
        .expect("rotation");
        reader.refresh().expect("rotated read");
        assert!(!reader.sessions.contains_key("s"));
        assert_eq!(
            reader.sessions["replacement"].phase.unwrap().label(),
            "idle"
        );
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
        let path = root.join(format!(
            "hosts/test-{}.jsonl",
            local_day().expect("local day")
        ));
        fs::write(
            &path,
            b"{\"session\":\"s\",\"event\":\"PermissionRequest\"}\n",
        )
        .expect("test history");
        let mut reader = Reader::new(root.clone(), "test".into());
        reader.refresh().expect("initial read");
        let attention = reader.sessions["s"].attention.clone();
        let sequence = reader.sequence;
        acknowledge(&root, "test", "s", &attention).expect("acknowledgement");
        reader.refresh().expect("acknowledged read");
        assert_eq!(reader.sessions["s"].phase.unwrap().label(), "waiting");
        assert_eq!(reader.sessions["s"].attention, attention);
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

    #[test]
    fn stale_process_and_codex_failure_are_not_reported_as_working() {
        let process = Process {
            parent: 11,
            group: 12,
            foreground: 12,
            started: "new".into(),
            command: String::new(),
        };
        let processes = HashMap::from([(12, process)]);
        let record = Session {
            pid: 12,
            started: "old".into(),
            ..Session::default()
        };
        assert!(!valid(&record, 11, &processes));
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        for event in ["UserPromptSubmit", "SessionEnd"] {
            reader.apply(Record {
                event: event.into(),
                agent: Some("codex".into()),
                session: Some("s".into()),
                ..Record::default()
            });
        }
        assert_eq!(reader.sessions["s"].phase.unwrap().label(), "failed");
    }
    /// One session opened in a second pane for a moment. Only a session start carries the
    /// process start time, so the first pane reports again without one.
    #[test]
    fn a_session_opened_twice_keeps_the_status_of_the_pane_that_stays() {
        let process = |started: &str| Process {
            parent: 11,
            group: 12,
            foreground: 12,
            started: started.into(),
            command: String::new(),
        };
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        for (event, pid, pane, start) in [
            ("SessionStart", 12, "%1", Some("first")),
            ("UserPromptSubmit", 12, "%1", None),
            ("SessionStart", 13, "%2", Some("second")),
            ("PostToolUse", 12, "%1", None),
            ("SessionEnd", 13, "%2", None),
            ("PostToolUse", 12, "%1", None),
        ] {
            reader.apply(Record {
                event: event.into(),
                agent: Some("claude".into()),
                session: Some("s".into()),
                agent_pid: Some(pid),
                agent_start: start.map(Into::into),
                tmux: Some(pane.into()),
                ..Record::default()
            });
        }
        let session = &reader.sessions["s"];
        assert_eq!((session.pid, session.pane.as_str()), (12, "%1"));
        assert!(valid(session, 11, &HashMap::from([(12, process("first"))])));
        // A start time that belongs to the same process still rejects a reused pid.
        reader.apply(Record {
            event: "SessionStart".into(),
            session: Some("s".into()),
            agent_pid: Some(12),
            agent_start: Some("first".into()),
            ..Record::default()
        });
        let session = &reader.sessions["s"];
        assert!(!valid(
            session,
            11,
            &HashMap::from([(12, process("reused"))])
        ));
    }
    #[test]
    fn finished_parent_stays_working_until_children_stop() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        for event in ["SubagentStart", "Stop"] {
            let record = Record {
                event: event.into(),
                session: Some("parent".into()),
                agent_id: (event == "SubagentStart").then(|| "child".into()),
                ..Record::default()
            };
            reader.apply(record);
        }
        assert_eq!(state(&reader.sessions["parent"], false, 0.0), "working");
        reader.apply(Record {
            event: "SubagentStop".into(),
            session: Some("parent".into()),
            agent_id: Some("child".into()),
            position: "day.jsonl:12".into(),
            ..Record::default()
        });
        assert_eq!(reader.sessions["parent"].attention, "day.jsonl:12");
        assert_eq!(reader.sessions["parent"].completion, "day.jsonl:12");
        assert_eq!(state(&reader.sessions["parent"], false, 0.0), "done");
        assert_eq!(state(&reader.sessions["parent"], true, 0.0), "idle");
    }

    fn event(kind: &str, ts: f64, pid: Option<u32>, child: Option<&str>) -> Record {
        Record {
            event: kind.into(),
            session: Some("parent".into()),
            agent_id: child.map(Into::into),
            agent_pid: pid,
            ts,
            ..Record::default()
        }
    }

    #[test]
    fn a_permission_notification_stays_yellow_until_the_tool_continues() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        let mut ask = event("Notification", 1., Some(7), None);
        ask.notification_type = Some("permission_prompt".into());
        reader.apply(ask);
        assert_eq!(state(&reader.sessions["parent"], true, 2.), "waiting");
        reader.apply(event("PostToolUse", 3., Some(7), None));
        assert_eq!(state(&reader.sessions["parent"], true, 4.), "working");
    }
    #[test]
    fn codex_question_keeps_one_attention_marker_across_background_tools() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        let ask = "request_user_input_async";
        for (offset, kind, tool, phase, marker) in [
            (1, "PreToolUse", ask, "waiting", 1),
            (2, "PostToolUse", ask, "waiting", 1),
            (3, "PreToolUse", "Bash", "waiting", 1),
            (4, "PostToolUse", "Bash", "waiting", 1),
            (5, "UserPromptSubmit", "", "working", 5),
            (6, "PreToolUse", ask, "waiting", 6),
            (7, "Stop", "", "done", 7),
        ] {
            reader.apply(Record {
                agent: Some("codex".into()),
                tool: Some(tool.into()),
                position: format!("day:{offset}"),
                ..event(kind, offset as f64, Some(9), None)
            });
            let parent = &reader.sessions["parent"];
            assert_eq!(state(parent, false, 10.), phase);
            assert_eq!(parent.attention, format!("day:{marker}"));
        }
    }

    #[test]
    fn a_codex_question_call_with_two_questions_stays_waiting_after_one_answer() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(Record {
            agent: Some("codex".into()),
            tool: Some("request_user_input_async".into()),
            questions: Some(2),
            position: "day:1".into(),
            ..event("PreToolUse", 1., Some(9), None)
        });
        reader.apply(event("PostToolUse", 2., Some(9), None));
        reader.apply(event("UserPromptSubmit", 3., Some(9), None));
        assert_eq!(state(&reader.sessions["parent"], false, 4.), "waiting");
        reader.apply(event("UserPromptSubmit", 4., Some(9), None));
        assert_eq!(state(&reader.sessions["parent"], false, 5.), "working");
    }

    #[test]
    fn a_waiting_label_rounds_like_the_menu_and_starts_at_a_minute() {
        for (seconds, label) in [
            (0.0, ""),
            (59.0, ""),
            (60.0, "1m"),
            (100.0, "2m"),
            (59.0 * 60.0, "59m"),
            (100.0 * 60.0, "2h"),
            (24.0 * 60.0 * 60.0, "1d"),
        ] {
            assert_eq!(waited(1000.0, 1000.0 + seconds), label);
        }
        assert_eq!(waited(0.0, 5000.0), "", "a record without a time");
        assert_eq!(waited(5000.0, 1000.0), "", "a clock that moved back");
    }

    #[test]
    fn the_wait_starts_when_the_agent_stops_or_asks() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        let since = |reader: &Reader| reader.sessions["parent"].needs_since;
        reader.apply(event("UserPromptSubmit", 100.0, Some(7), None));
        reader.apply(event("Stop", 200.0, Some(7), None));
        assert_eq!(since(&reader), 200.0);
        reader.apply(event("Notification", 260.0, Some(7), None));
        assert_eq!(since(&reader), 200.0, "a reminder is not a new wait");
        reader.apply(event("Stop", 300.0, Some(7), None));
        assert_eq!(since(&reader), 300.0, "a turn without a prompt ended");
        reader.apply(event("UserPromptSubmit", 400.0, Some(7), None));
        reader.apply(event("PermissionRequest", 500.0, Some(7), None));
        assert_eq!(since(&reader), 500.0);
    }

    #[test]
    fn the_wait_starts_at_the_last_child_of_a_finished_parent() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(event("UserPromptSubmit", 100.0, Some(7), None));
        reader.apply(event("SubagentStart", 101.0, Some(7), Some("child")));
        reader.apply(event("Stop", 200.0, Some(7), None));
        reader.apply(event("SubagentStop", 350.0, Some(7), Some("child")));
        assert_eq!(reader.sessions["parent"].needs_since, 350.0);
    }

    #[test]
    fn a_new_process_forgets_children_that_never_stopped() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(event("UserPromptSubmit", 100.0, Some(7), None));
        reader.apply(event("SubagentStart", 101.0, Some(7), Some("lost")));
        reader.apply(event("StopFailure", 102.0, Some(7), None));
        reader.apply(event("UserPromptSubmit", 900.0, Some(8), None));
        reader.apply(event("Stop", 910.0, Some(8), None));
        assert!(reader.sessions["parent"].children.is_empty());
        assert_eq!(state(&reader.sessions["parent"], false, 910.0), "done");
    }

    #[test]
    fn a_start_two_hours_older_than_the_parent_work_stops_counting() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(event("UserPromptSubmit", 1000.0, Some(7), None));
        reader.apply(event("SubagentStart", 1001.0, Some(7), Some("gone")));
        reader.apply(event("Stop", 1010.0, Some(7), None));
        assert_eq!(state(&reader.sessions["parent"], false, 1010.0), "working");
        reader.apply(event("UserPromptSubmit", 9000.0, Some(7), None));
        reader.apply(event("Stop", 9010.0, Some(7), None));
        assert_eq!(state(&reader.sessions["parent"], false, 9010.0), "done");
    }

    #[test]
    fn a_renewed_teammate_survives_compaction_and_still_counts() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(event("UserPromptSubmit", 1000.0, Some(7), None));
        reader.apply(event("SubagentStart", 1001.0, Some(7), Some("mate")));
        reader.apply(event("SubagentStop", 7000.0, Some(7), Some("mate")));
        reader.apply(event("SubagentStart", 7000.0, Some(7), Some("mate")));
        reader.apply(event("SessionStart", 7100.0, Some(7), None));
        reader.apply(event("Stop", 9000.0, Some(7), None));
        assert_eq!(state(&reader.sessions["parent"], false, 9000.0), "working");
    }

    #[test]
    fn a_lost_start_under_a_quiet_parent_stops_counting_on_the_clock() {
        let mut reader = Reader::new(PathBuf::new(), "test".into());
        reader.apply(event("UserPromptSubmit", 1000.0, Some(7), None));
        reader.apply(event("SubagentStart", 1001.0, Some(7), Some("cancelled")));
        reader.apply(event("Stop", 1038.0, Some(7), None));
        let parent = &reader.sessions["parent"];
        assert_eq!(state(parent, false, 1001.0 + CHILD_LIMIT - 1.0), "working");
        assert_eq!(state(parent, false, 1001.0 + CHILD_LIMIT), "done");
        assert_eq!(state(parent, true, 1001.0 + CHILD_LIMIT), "idle");
    }
}
