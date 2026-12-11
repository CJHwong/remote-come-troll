//! Read complete records once. A partially appended event is retried at its original byte offset.
use super::{integer, string, valid_id};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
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

    pub fn ingest_at(&mut self, line: &[u8], filename: &str, end: u64) {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let id = string(&record, "session");
        let kind = string(&record, "event");
        if !valid_id(id) || kind.is_empty() {
            return;
        }
        if kind == "Acknowledged" {
            if let Some(event) = self.latest.get_mut(id) {
                event.acknowledge(&record);
            }
            return;
        }
        if (kind == "RunEnd" || string(&record, "agent").is_empty())
            && !self.latest.contains_key(id)
        {
            return;
        }
        let event = self
            .latest
            .entry(id.into())
            .or_insert_with(|| Event::new(id));
        event.fold(&record, filename, end);
    }
}
fn timestamp(v: &Value) -> f64 {
    v["ts"]
        .as_f64()
        .or_else(|| v["ts"].as_str().and_then(|s| s.parse().ok()))
        .filter(|t| t.is_finite())
        .unwrap_or(0.)
}
#[derive(Default)]
struct Cursor {
    inode: u64,
    size: u64,
    modified: (i64, i64),
    offset: u64,
}
impl Cursor {
    fn replaced(&self, meta: &Metadata) -> bool {
        self.inode != meta.ino()
            || self.size > meta.len()
            || (self.size == meta.len() && self.modified != (meta.mtime(), meta.mtime_nsec()))
    }
}
#[derive(Default)]
pub(super) struct Reader {
    offsets: HashMap<PathBuf, Cursor>,
    pub events: Events,
}
impl Reader {
    pub fn read(&mut self, base: &Path, host: &str) {
        let files = candidates(&hosts_dir(base), host)
            .into_iter()
            .filter_map(|file| {
                let meta = fs::metadata(&file).ok()?;
                meta.is_file().then_some((file, meta))
            })
            .collect::<Vec<_>>();
        if files
            .iter()
            .any(|(path, meta)| self.offsets.get(path).is_some_and(|c| c.replaced(meta)))
        {
            // Offsets in a receipt belong to the old contents. Fold the replacement from scratch.
            self.offsets.clear();
            self.events = Events::default();
        }
        for (file, meta) in files {
            let cursor = self.offsets.entry(file.clone()).or_default();
            if cursor.inode == meta.ino() && cursor.size == meta.len() {
                continue;
            }
            let Ok(mut stream) = File::open(&file) else {
                continue;
            };
            if stream.seek(SeekFrom::Start(cursor.offset)).is_err() {
                continue;
            }
            let filename = file.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let mut reader = BufReader::new(stream.take(meta.len().saturating_sub(cursor.offset)));
            let mut line = Vec::new();
            loop {
                line.clear();
                let Ok(size) = reader.read_until(b'\n', &mut line) else {
                    break;
                };
                if size == 0 || line.last() != Some(&b'\n') {
                    break;
                }
                cursor.offset += size as u64;
                self.events.ingest_at(&line, filename, cursor.offset);
            }
            cursor.size = meta.len();
            cursor.inode = meta.ino();
            cursor.modified = (meta.mtime(), meta.mtime_nsec());
        }
    }
}
pub(super) fn hosts_dir(base: &Path) -> PathBuf {
    if base.join("hosts").is_dir() {
        base.join("hosts")
    } else {
        base.into()
    }
}
fn candidates(directory: &Path, host: &str) -> Vec<PathBuf> {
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
    let (name, offset) = agent_stat_session::marker_parts(marker)?;
    if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
        return None;
    }
    (offset > 0).then_some((name, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
