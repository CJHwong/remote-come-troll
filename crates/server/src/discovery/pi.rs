//! The sessions of Pi. They come only from the events of its recorder, so a Pi without the
//! recorder has no row. The session file must confirm the session id before anyone reads it.
use super::{
    Session,
    events::{Event, Events},
    profiles::owned_file,
    scan::{self, Origin, Panes, Processes},
};
use rc_troll_agents::PI;
use serde_json::Value;
use std::{
    collections::HashMap,
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const HOME: &str = ".pi/agent";
/// The first line holds an id, a time and two paths.
const HEADER_LIMIT: u64 = 65536;

/// The first line of each session file that a row points to. The scan runs often, so it reads
/// a line again only for another file, or for one that had no complete line yet.
#[derive(Default)]
pub(super) struct Headers(HashMap<PathBuf, Header>);
struct Header {
    inode: (u64, u64),
    size: u64,
    session: Option<String>,
}
impl Headers {
    fn confirm(&mut self, file: &Path, id: &str) -> io::Result<bool> {
        let meta = file.metadata()?;
        let inode = (meta.dev(), meta.ino());
        let known = self.0.get(file).filter(|header| {
            header.inode == inode && (header.session.is_some() || header.size == meta.len())
        });
        if let Some(header) = known {
            return Ok(header.session.as_deref() == Some(id));
        }
        let session = session_of(file)?;
        let confirmed = session.as_deref() == Some(id);
        let header = Header {
            inode,
            size: meta.len(),
            session,
        };
        self.0.insert(file.into(), header);
        Ok(confirmed)
    }
}
fn session_of(file: &Path) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    BufReader::new(File::open(file)?)
        .take(HEADER_LIMIT)
        .read_until(b'\n', &mut line)?;
    let header = serde_json::from_slice::<Value>(&line).unwrap_or_default();
    let id = header["id"]
        .as_str()
        .filter(|_| header["type"] == "session");
    Ok(id.map(str::to_owned))
}

pub(super) fn local_rows(
    hostname: &str,
    headers: &mut Headers,
    events: &Events,
    panes: &Panes,
    procs: &Processes,
) -> Vec<Session> {
    let default = PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(HOME);
    let config = default.to_string_lossy();
    let origin = Origin {
        host: "Local",
        hostname,
        ssh: "",
        config: &config,
        profile: PI.runtime(),
    };
    let mut rows = rows(&origin, events, panes, procs);
    for row in &mut rows {
        let hint = reported(events, row).map_or("", |e| e.transcript_path.as_str());
        if hint.is_empty() {
            continue;
        }
        let sessions = Path::new(&row.config_dir).join("sessions");
        let confirmed = owned_file(&sessions, Path::new(hint))
            .is_some_and(|file| headers.confirm(&file, &row.session_id).unwrap_or(false));
        if confirmed {
            row.transcript_path = hint.into();
        }
    }
    headers.0.retain(|file, _| file.exists());
    rows
}

/// The rows without their session file. `config_dir` is the home that the event names.
fn rows(origin: &Origin, events: &Events, panes: &Panes, procs: &Processes) -> Vec<Session> {
    let mut rows = scan::event_rows(PI, origin, panes, procs, events);
    for row in &mut rows {
        let Some(event) = reported(events, row) else {
            continue;
        };
        if !event.agent_home.is_empty() {
            row.config_dir.clone_from(&event.agent_home);
        }
        // The recorder always knows the best title, and the one in the file is older.
        row.named = !event.title.trim().is_empty();
        if !row.named
            && let Some(title) = row.title.strip_prefix("π - ")
        {
            row.title = title.into();
        }
    }
    scan::complete_titles(&mut rows);
    rows
}
fn reported<'a>(events: &'a Events, row: &Session) -> Option<&'a Event> {
    let event = events.latest.get(&row.session_id)?;
    (event.pid == row.agent_pid).then_some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Pane, Proc};
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    const PID: i32 = 11;

    fn report(events: &mut Events, end: u64, id: &str, event: &str, extra: Value) {
        let mut record = json!({"ts":10,"agent":"pi","session":id,"event":event,
            "agent_pid":PID,"cwd":"/work"});
        let fields = record.as_object_mut().unwrap();
        fields.extend(extra.as_object().unwrap().clone());
        events.ingest_at(record.to_string().as_bytes(), "day", end);
    }
    fn header(id: &str) -> String {
        json!({"type":"session","version":3,"id":id,"cwd":"/work"}).to_string() + "\n"
    }
    fn look(headers: &mut Headers, events: &Events, title: &str) -> Vec<Session> {
        let pane = Pane {
            pane_id: "%1".into(),
            pane_pid: PID,
            title: title.into(),
            ..Default::default()
        };
        let process = Proc {
            pid: PID,
            comm: "pi".into(),
            ..Default::default()
        };
        let panes = Panes::from([("%1".into(), pane)]);
        let procs = Processes::from([(PID, process)]);
        local_rows("desk", headers, events, &panes, &procs)
    }

    #[test]
    fn a_title_comes_from_the_event_then_from_the_pane_then_from_the_id() {
        let mut events = Events::default();
        let id = "a-long-made-up-id";
        report(&mut events, 1, id, "SessionStart", json!({}));
        for (pane, title) in [("π - work", "work"), ("", "a-long-made-")] {
            let row = look(&mut Headers::default(), &events, pane).remove(0);
            assert_eq!((row.title.as_str(), row.named), (title, false));
        }
        let title = json!({"title":"Fix the tests"});
        report(&mut events, 2, id, "SessionUpdate", title);
        let row = look(&mut Headers::default(), &events, "π - work").remove(0);
        assert_eq!((row.title.as_str(), row.named), ("Fix the tests", true));
        assert_eq!((row.runtime.as_str(), row.profile.as_str()), ("pi", "pi"));
        assert!(row.config_dir.ends_with("/.pi/agent"));
        assert!(row.thread_verified && !row.status_official);
        assert!(row.transcript_path.is_empty());
    }

    #[test]
    fn a_session_file_counts_only_in_the_home_and_with_the_id_of_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().join("home/sessions/work");
        fs::create_dir_all(&sessions).unwrap();
        let [good, link, other, late, outside] = [
            sessions.join("time_a.jsonl"),
            sessions.join("link_a.jsonl"),
            sessions.join("other_a.jsonl"),
            sessions.join("late_a.jsonl"),
            temp.path().join("time_a.jsonl"),
        ];
        fs::write(&good, header("a")).unwrap();
        fs::write(&outside, header("a")).unwrap();
        fs::write(&other, header("b")).unwrap();
        fs::write(&late, "{\"type\":\"sess").unwrap();
        symlink(&outside, &link).unwrap();
        let mut headers = Headers::default();
        let mut find = |path: &Path| {
            let mut events = Events::default();
            let files = json!({"agent_home":temp.path().join("home"),"transcript_path":path});
            report(&mut events, 1, "a", "SessionStart", files);
            look(&mut headers, &events, "").remove(0).transcript_path
        };
        assert_eq!(find(&good), good.to_string_lossy());
        for path in [
            &outside,
            &link,
            &other,
            &late,
            &sessions,
            &sessions.join("no"),
        ] {
            assert_eq!(find(path), "", "{}", path.display());
        }
        fs::write(&late, header("a")).unwrap();
        assert_eq!(find(&late), late.to_string_lossy(), "the line is complete");
        let replacement = sessions.join("new");
        fs::write(&replacement, header("b")).unwrap();
        fs::rename(&replacement, &good).unwrap();
        assert_eq!(find(&good), "", "another file has this name now");
    }

    #[test]
    fn a_new_session_in_the_same_process_replaces_the_old_row() {
        for end in [true, false] {
            let mut events = Events::default();
            report(&mut events, 1, "old", "SessionStart", json!({}));
            if end {
                report(&mut events, 2, "old", "SessionEnd", json!({}));
            }
            report(&mut events, 3, "new", "SessionStart", json!({}));
            let rows = look(&mut Headers::default(), &events, "");
            let ids: Vec<_> = rows.iter().map(|row| &row.session_id).collect();
            assert_eq!(ids, ["new"], "the old session ended: {end}");
            // The user goes back to the first session with /resume.
            report(&mut events, 4, "old", "SessionStart", json!({}));
            let rows = look(&mut Headers::default(), &events, "");
            assert_eq!((rows.len(), rows[0].session_id.as_str()), (1, "old"));
        }
    }
}
