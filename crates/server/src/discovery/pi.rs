//! The sessions of Pi. They come only from the events of its recorder, so a Pi without the
//! recorder has no row. The session file must confirm the session id before anyone reads it.
use super::{
    Session,
    events::{Event, Events},
    profiles::owned_file,
    remote_profiles::SAFE_FILE,
    remotes::script,
    scan::{self, Origin, Panes, Processes},
};
use crate::transport::{Host, quote, remote_path_expr};
use rc_troll_agents::PI;
use rc_troll_session::Position;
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
pub(super) const REMOTE_HOME: &str = "~/.pi/agent";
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
pub(super) fn rows(
    origin: &Origin,
    events: &Events,
    panes: &Panes,
    procs: &Processes,
) -> Vec<Session> {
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

/// The session files on another machine that this server already asked for.
#[derive(Default)]
pub(super) struct Files(HashMap<(String, i32), Asked>);
struct Asked {
    home: String,
    hint: String,
    /// The last event before the question. After a refusal, only a newer event asks again.
    position: Option<Position>,
    found: Option<Found>,
}
struct Found {
    home: String,
    path: String,
}
impl Asked {
    fn answers(&self, event: &Event) -> bool {
        self.home == event.agent_home
            && self.hint == event.transcript_path
            && (self.found.is_some() || self.position == event.position)
    }
}
/// The other machine checks its own file and sends back only the names. `JSON.stringify` writes
/// the header, so a quote inside a value has a backslash and cannot look like the id.
const PI_FILE: &str = r#"pi_file() {
 file=$(safe_file "$2/sessions" "$3") || return 0
 first=$(head -c 65536 "$file" | head -n 1) || return 0
 case "$first" in '{"type":"session",'*"\"id\":\"$1\""*) printf '%s\0%s\0%s\0' "$1" "$2" "$file";; esac
}
"#;
impl Files {
    /// Fill in the session files of `rows` with one request, or with none if no row is new.
    pub async fn find(
        &mut self,
        host: &Host,
        events: &Events,
        rows: &mut [Session],
    ) -> Result<(), String> {
        self.0.retain(|(id, pid), _| {
            rows.iter()
                .any(|row| row.session_id == *id && row.agent_pid == *pid)
        });
        let mut asked = HashMap::new();
        let mut body = [SAFE_FILE, PI_FILE].concat();
        for row in rows.iter() {
            let Some(event) = reported(events, row).filter(|e| !e.transcript_path.is_empty())
            else {
                continue;
            };
            let key = (row.session_id.clone(), row.agent_pid);
            if self.0.get(&key).is_some_and(|known| known.answers(event)) {
                continue;
            }
            body.push_str(&format!(
                "pi_file {} {} {}\n",
                quote(&row.session_id),
                remote_path_expr(&row.config_dir),
                quote(&event.transcript_path)
            ));
            let question = Asked {
                home: event.agent_home.clone(),
                hint: event.transcript_path.clone(),
                position: event.position.clone(),
                found: None,
            };
            asked.insert(row.session_id.clone(), (row.agent_pid, question));
        }
        if !asked.is_empty() {
            let answer = script(host, &body, 10).await?;
            let mut found = answers(&answer)?;
            for (id, (pid, mut question)) in asked {
                question.found = found.remove(&id);
                self.0.insert((id, pid), question);
            }
        }
        for row in rows {
            let known = self.0.get(&(row.session_id.clone(), row.agent_pid));
            if let Some(found) = known.and_then(|asked| asked.found.as_ref()) {
                row.config_dir.clone_from(&found.home);
                row.transcript_path.clone_from(&found.path);
            }
        }
        Ok(())
    }
}
fn answers(bytes: &[u8]) -> Result<HashMap<String, Found>, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split('\0');
    let mut found = HashMap::new();
    while let Some(id) = fields.next().filter(|id| !id.is_empty()) {
        let home = fields.next().ok_or("missing the home of a Pi session")?;
        let path = fields.next().ok_or("missing the file of a Pi session")?;
        let file = Found {
            home: home.into(),
            path: path.into(),
        };
        found.insert(id.into(), file);
    }
    Ok(found)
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

    #[tokio::test]
    async fn another_machine_confirms_its_own_session_files_and_is_asked_once() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("special 'home'");
        let sessions = home.join("sessions/work $x");
        fs::create_dir_all(&sessions).unwrap();
        let outside = temp.path().join("time_a.jsonl");
        fs::write(&outside, header("a")).unwrap();
        let [good, link, other] =
            ["time_a.jsonl", "link_a.jsonl", "other_a.jsonl"].map(|name| sessions.join(name));
        fs::write(&good, header("a")).unwrap();
        let trap = json!({"type":"session","version":3,"id":"b","cwd":"/x\"id\":\"a\""});
        fs::write(&other, trap.to_string()).unwrap();
        symlink(&outside, &link).unwrap();

        let row = Session {
            session_id: "a".into(),
            agent_pid: PID,
            config_dir: home.to_string_lossy().into(),
            ..Default::default()
        };
        let mut files = Files::default();
        let mut end = 0;
        let mut events = Events::default();
        for (path, right) in [
            (&outside, false),
            (&link, false),
            (&other, false),
            (&good, true),
        ] {
            end += 1;
            let fields = json!({"agent_home":home,"transcript_path":path});
            report(&mut events, end, "a", "SessionUpdate", fields);
            let mut rows = [row.clone()];
            files
                .find(&Host::local(), &events, &mut rows)
                .await
                .unwrap();
            let expected = if right {
                fs::canonicalize(path).unwrap()
            } else {
                PathBuf::new()
            };
            assert_eq!(Path::new(&rows[0].transcript_path), expected);
            assert_eq!(Path::new(&rows[0].config_dir), home);
        }
        // This machine cannot be reached, so an answer comes from memory only.
        let away = Host::remote("away", "-invalid");
        let mut rows = [row.clone()];
        files.find(&away, &events, &mut rows).await.unwrap();
        assert!(!rows[0].transcript_path.is_empty());
        let mut none = [];
        files.find(&away, &events, &mut none).await.unwrap();
        assert!(files.0.is_empty(), "an ended session leaves the memory");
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
