//! Persist complete line boundaries. Never advance past a partial append.
use super::valid_id;
use rc_troll_session::{Action, Event as Record, FileCursor, Position, Store};
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration as WallDuration, SystemTime},
};

#[path = "reduce.rs"]
mod reduce;
pub(super) use reduce::Event;

#[derive(Clone, Default)]
pub(super) struct Events {
    pub latest: HashMap<String, Event>,
}
impl Events {
    pub fn title(&self, id: &str) -> &str {
        self.latest.get(id).map(|e| e.title.as_str()).unwrap_or("")
    }

    // An on-demand ssh tail is also used to verify a command target. No tail
    // may advance a durable cursor because its first chunk can start mid-file.
    pub fn ingest_at(&mut self, line: &[u8], filename: &str, end: u64) {
        let Ok(record) = serde_json::from_slice::<Record>(line) else {
            return;
        };
        let Some(id) = record.session.as_deref().filter(|id| valid_id(id)) else {
            return;
        };
        if !self.latest.contains_key(id)
            && (record.agent.as_deref().unwrap_or("").is_empty()
                || matches!(record.event.as_str(), "Acknowledged" | "RunEnd")
                || record.agent_id.as_deref().is_some_and(|s| !s.is_empty()))
        {
            return;
        }
        let id = id.to_owned();
        let mut session = self
            .latest
            .remove(&id)
            .map(|e| e.session)
            .unwrap_or_default();
        session.apply(
            record,
            Position {
                file: filename.into(),
                offset: end,
            },
        );
        self.latest
            .insert(id.clone(), Event::from_session(&id, session));
    }
}

fn stamp(meta: &Metadata) -> (i64, i64) {
    (meta.mtime(), meta.mtime_nsec())
}
pub(super) fn matches(cursor: &FileCursor, meta: &Metadata) -> bool {
    cursor.inode == meta.ino() && cursor.size == meta.len() && cursor.modified == stamp(meta)
}

#[derive(Default)]
pub(super) struct Reader {
    pub events: Events,
    pub loaded: bool,
}
impl Reader {
    pub fn read(
        &mut self,
        store: &mut Store,
        base: &Path,
        hostname: &str,
        host: &str,
    ) -> io::Result<bool> {
        let paths = candidates(&hosts_dir(base), hostname);
        let changed = replay(store, host, &paths)?;
        if changed || !self.loaded {
            self.loaded = true;
            self.events.latest.clear();
            let prefix = format!("{host}/");
            for (key, row) in store
                .sessions
                .range(prefix.clone()..)
                .take_while(|(key, _)| key.starts_with(&prefix))
            {
                if row.position.is_some() {
                    let id = &key[prefix.len()..];
                    self.events
                        .latest
                        .insert(id.into(), Event::from_session(id, row.clone()));
                }
            }
        }
        Ok(changed)
    }
}

pub(super) fn replay(store: &mut Store, host: &str, paths: &[PathBuf]) -> io::Result<bool> {
    let mut changed = false;
    for path in paths {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) if m.is_file() => m,
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let key = format!("{host}/{filename}");
        let mut cursor = store.files.get(&key).cloned().unwrap_or(FileCursor {
            clean: true,
            ..Default::default()
        });
        if matches(&cursor, &meta) {
            continue;
        }
        let mut stream = File::open(path)?;
        if cursor.inode != 0 && (cursor.inode != meta.ino() || cursor.size >= meta.len()) {
            // A replacement invalidates positions and receipts for this file.
            let prefix = format!("{host}/");
            store.sessions.retain(|k, s| {
                !k.starts_with(&prefix) || s.position.as_ref().is_none_or(|p| p.file != filename)
            });
            store.memory.invalidate(host, filename);
            cursor = FileCursor {
                clean: true,
                ..Default::default()
            };
        }
        stream.seek(SeekFrom::Start(cursor.offset))?;
        let mut reader = BufReader::new(stream.take(meta.len().saturating_sub(cursor.offset)));
        let mut line = Vec::new();
        loop {
            line.clear();
            let size = reader.read_until(b'\n', &mut line)?;
            if size == 0 || line.last() != Some(&b'\n') {
                break;
            }
            cursor.offset += size as u64;
            cursor.records += 1;
            match serde_json::from_slice::<Record>(&line) {
                Ok(event)
                    if event.session.as_deref().is_some_and(valid_id)
                        && !event.event.is_empty() =>
                {
                    store.reduce(Action::Event(
                        host.into(),
                        Box::new(event),
                        Position {
                            file: filename.into(),
                            offset: cursor.offset,
                        },
                    ));
                }
                _ => cursor.clean = false,
            }
        }
        cursor.size = meta.len();
        cursor.inode = meta.ino();
        cursor.modified = stamp(&meta);
        store.files.insert(key, cursor);
        changed = true;
    }
    Ok(changed)
}
pub(super) fn hosts_dir(base: &Path) -> PathBuf {
    if base.join("hosts").is_dir() {
        base.join("hosts")
    } else {
        base.into()
    }
}
pub(super) fn candidates(directory: &Path, host: &str) -> Vec<PathBuf> {
    let paths = super::children(directory);
    let prefix = format!("{host}-");
    let mut named = paths
        .iter()
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.strip_prefix(&prefix)
                    .and_then(|s| s.strip_suffix(".jsonl"))
                    .is_some_and(|d| {
                        d.len() == 10
                            && d.bytes().enumerate().all(|(i, b)| {
                                if i == 4 || i == 7 {
                                    b == b'-'
                                } else {
                                    b.is_ascii_digit()
                                }
                            })
                    })
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    if !named.is_empty() {
        named.sort();
        return named;
    }
    let cutoff = SystemTime::now() - WallDuration::from_secs(2 * 86400);
    let mut recent = paths
        .into_iter()
        .filter_map(|p| {
            let time = p.metadata().ok()?.modified().ok()?;
            (p.extension().is_some_and(|e| e == "jsonl") && time >= cutoff).then_some((time, p))
        })
        .collect::<Vec<_>>();
    recent.sort_unstable_by(|a, b| b.cmp(a));
    recent.truncate(4);
    let mut files: Vec<_> = recent.into_iter().map(|(_, p)| p).collect();
    files.sort();
    files
}
pub(super) fn marker_parts(marker: &str) -> Option<(&str, u64)> {
    let (name, offset) = rc_troll_session::marker_parts(marker)?;
    if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
        return None;
    }
    (offset > 0).then_some((name, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    const F: &str = "desk-2026-12-10.jsonl";
    #[test]
    fn pane_marker_requires_a_positive_record_boundary_and_a_filename() {
        assert_eq!(
            marker_parts("desk:alias-2026-12-10.jsonl:10"),
            Some(("desk:alias-2026-12-10.jsonl", 10))
        );
        for invalid in [":5", "file:0", "../hosts/log:12", "..:1", "file:x"] {
            assert_eq!(marker_parts(invalid), None);
        }
    }
    fn put(stream: &mut Events, end: u64, name: &str, t: f64, extra: Value) {
        let mut row = json!({"event":name,"session":"s","ts":t,"agent":"codex"});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        stream.ingest_at(&serde_json::to_vec(&row).unwrap(), F, end);
    }
    #[test]
    fn codex_question_survives_delivery_work_and_checkpoint_until_the_user_replies() {
        let mut s = Events::default();
        let question = json!({"tool":"request_user_input_async","turn":"one","agent_pid":22});
        put(&mut s, 10, "PreToolUse", 10., question.clone());
        put(&mut s, 20, "PostToolUse", 10., question.clone());
        put(
            &mut s,
            30,
            "PreToolUse",
            30.,
            json!({"tool":"Bash","turn":"one"}),
        );
        let saved = serde_json::to_vec(&s.latest["s"].session).unwrap();
        s.latest.get_mut("s").unwrap().session = serde_json::from_slice(&saved).unwrap();
        put(
            &mut s,
            40,
            "PostToolUse",
            31.,
            json!({"tool":"Bash","turn":"one"}),
        );
        let e = &s.latest["s"];
        assert_eq!(e.state(31., None), "waiting");
        assert_eq!(e.session.detail(31), "Waiting for your answer");
        assert_eq!(e.attention_position(), Some((F, 10)));
        let mut row = crate::Session {
            runtime: "codex".into(),
            agent_pid: 22,
            ..Default::default()
        };
        crate::discovery::overlay(&mut row, e, 31.);
        assert!(row.needs_input);
        assert_eq!(row.dot(), "attention");
        assert_eq!(row.status, "needs_you");
        row.seen = format!("{F}:10");
        crate::discovery::overlay(&mut row, e, 31.);
        assert_eq!(row.dot(), "ready");
        assert!(row.needs_input);
        put(&mut s, 50, "UserPromptSubmit", 60., json!({"turn":"one"}));
        crate::discovery::overlay(&mut row, &s.latest["s"], 60.);
        assert!(!row.needs_input);
        assert_eq!(row.dot(), "working");
        put(&mut s, 60, "PreToolUse", 61., question);
        assert!(!s.latest["s"].acknowledged(Some((F, 10))));
        put(
            &mut s,
            70,
            "PreToolUse",
            62.,
            json!({"agent_pid":23,"tool":"Bash"}),
        );
        assert!(!s.latest["s"].needs_input());
    }

    #[test]
    fn codex_call_with_two_questions_needs_two_replies() {
        let mut s = Events::default();
        let question =
            json!({"tool":"request_user_input_async","turn":"one","agent_pid":22,"questions":2});
        put(&mut s, 10, "PreToolUse", 10., question);
        assert_eq!(s.latest["s"].state(10., None), "waiting");
        put(&mut s, 20, "UserPromptSubmit", 20., json!({"turn":"one"}));
        assert_eq!(
            s.latest["s"].state(21., None),
            "waiting",
            "the first answer must keep the second question open"
        );
        assert_eq!(s.latest["s"].session.detail(21), "Waiting for your answer");
        put(&mut s, 30, "UserPromptSubmit", 30., json!({"turn":"one"}));
        assert!(!s.latest["s"].needs_input());
        assert_eq!(s.latest["s"].state(31., None), "working");
    }

    #[test]
    fn receipt_covers_only_the_ask_it_named_even_in_one_second() {
        let mut s = Events::default();
        put(
            &mut s,
            100,
            "Stop",
            10.,
            json!({"turn":"turn","agent_pid":13,"tmux":"%1","title":"original"}),
        );
        let ack = json!({"session":"s","event":"Acknowledged","ts":900,"file":F,"offset":100});
        s.ingest_at(ack.to_string().as_bytes(), F, 180);
        put(
            &mut s,
            240,
            "Notification",
            11.,
            json!({"turn":"turn","notification_type":"idle_prompt"}),
        );
        let row = &s.latest["s"];
        assert_eq!(row.state(11., None), "idle");
        assert!(row.acknowledged(None));
        assert!(!row.needs_input());
        assert_eq!(row.attention_position(), Some((F, 100)));
        assert_eq!(row.attention_ts(), 10.);
        assert_eq!(
            (row.pid, row.pid_ts, row.ts, row.tmux.as_str()),
            (13, 10., 11., "%1")
        );
        put(&mut s, 370, "PermissionRequest", 11., json!({}));
        s.ingest_at(ack.to_string().as_bytes(), F, 500);
        let row = &s.latest["s"];
        assert!(!row.acknowledged(None));
        assert!(row.acknowledged(Some((F, 370))));
        assert_eq!(row.state(11., None), "waiting");
        assert!(row.needs_input());
        assert_eq!(row.input_detail(), "permission");
        assert_eq!(s.title("s"), "original");
    }
    #[test]
    fn workers_never_replace_parent_identity_and_expire_at_two_hours() {
        let mut s = Events::default();
        put(
            &mut s,
            10,
            "UserPromptSubmit",
            100.,
            json!({"agent_pid":7,"tmux":"%1"}),
        );
        put(
            &mut s,
            20,
            "SubagentStart",
            102.,
            json!({"agent_id":"child","agent_pid":90,"tmux":"%9"}),
        );
        put(&mut s, 30, "Stop", 103., json!({"turn":"t"}));
        put(
            &mut s,
            40,
            "PostToolUse",
            104.,
            json!({"agent_id":"child","title":"foreign"}),
        );
        let row = &s.latest["s"];
        assert_eq!(row.ts, 103.);
        assert_eq!(row.pid, 7);
        assert_eq!(row.tmux, "%1");
        assert_eq!(row.state(7301., None), "working");
        assert_eq!(row.state(7302., None), "done");
        assert!(!row.needs_input());
        put(
            &mut s,
            50,
            "SubagentStop",
            110.,
            json!({"agent_id":"child"}),
        );
        assert_eq!(s.latest["s"].state(111., None), "done");
        assert_eq!(s.latest["s"].attention_position(), Some((F, 30)));
        put(
            &mut s,
            60,
            "SubagentStart",
            114.,
            json!({"agent_id":"lost"}),
        );
        put(&mut s, 70, "SessionStart", 115., json!({"agent_pid":8}));
        put(&mut s, 80, "Stop", 116., json!({}));
        assert_eq!(s.latest["s"].state(117., None), "done");
    }
    #[test]
    fn notification_alone_never_changes_phase_or_invents_a_permission_prompt() {
        let mut s = Events::default();
        put(&mut s, 10, "PreToolUse", 10., json!({}));
        put(&mut s, 20, "Notification", 11., json!({}));
        assert_eq!(s.latest["s"].state(12., None), "working");
        assert!(!s.latest["s"].needs_input());
        put(
            &mut s,
            30,
            "Notification",
            12.,
            json!({"notification_type":"permission_prompt"}),
        );
        assert!(s.latest["s"].needs_input());
        assert_eq!(s.latest["s"].state(12., None), "working");
        put(&mut s, 40, "PostToolUse", 13., json!({}));
        assert!(!s.latest["s"].needs_input());
        put(&mut s, 50, "SessionEnd", 14., json!({}));
        assert_eq!(s.latest["s"].state(14., None), "failed");
        assert!(s.latest["s"].ended());
    }
}
