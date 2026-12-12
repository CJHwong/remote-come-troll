#![warn(clippy::undocumented_unsafe_blocks)]
//! The hook response stays independent of storage failures. The orchestrator end bridge reports failures.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    ffi::CStr,
    fs::{DirBuilder, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Deserialize)]
struct Payload {
    hook_event_name: Option<String>,
    session_id: Option<String>,
    transcript_path: Option<String>,
    source: Option<String>,
    agent_id: Option<String>,
    cwd: Option<String>,
    prompt_id: Option<String>,
    turn_id: Option<String>,
    model: Option<String>,
    session_title: Option<Value>,
    tool_name: Option<String>,
    duration_ms: Option<serde_json::Number>,
    last_assistant_message: Option<String>,
    notification_type: Option<String>,
}

fn variable(name: &str) -> Option<String> {
    env::var(name).ok().filter(|s| !s.is_empty())
}

fn state_directory() -> io::Result<PathBuf> {
    variable("RC_TROLL_DIR")
        .map(PathBuf::from)
        .or_else(|| variable("HOME").map(|p| Path::new(&p).join(".local/state/rc-troll")))
        .ok_or_else(|| io::Error::other("no events directory"))
}

fn clock() -> io::Result<(i64, String)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs() as libc::time_t;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: now and the MaybeUninit pointer are valid for the call.
    if unsafe { libc::localtime_r(&now, tm.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: localtime_r returned a non-null pointer, so tm is initialized.
    let tm = unsafe { tm.assume_init() };
    Ok((
        now as i64,
        format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        ),
    ))
}

fn hostname() -> io::Result<String> {
    let mut buffer = [0; 256];
    // SAFETY: buffer is writable and its length is passed to the call.
    if unsafe { libc::gethostname(buffer.as_mut_ptr(), buffer.len() - 1) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: gethostname wrote a null-terminated name into buffer.
    let full = unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_str()
        .map_err(io::Error::other)?;
    let host = full.strip_suffix(".local").unwrap_or(full);
    if host.is_empty() || host.contains('/') {
        return Err(io::Error::other("invalid local hostname"));
    }
    Ok(host.to_owned())
}

fn append(root: &Path, host: &str, day: &str, record: &Value) -> io::Result<()> {
    let hosts = root.join("hosts");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&hosts)?;
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(hosts.join(format!("{host}-{day}.jsonl")))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("event log is not a regular file"));
    }
    let mut bytes = serde_json::to_vec(record)?;
    bytes.push(b'\n');
    // One O_APPEND write keeps this JSON line together beside independent hook processes.
    if file.write(&bytes)? != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short event append",
        ));
    }
    Ok(())
}

fn one_line(text: &str, limit: usize) -> String {
    let mut last_break = false;
    text.chars()
        .filter_map(|c| {
            let is_break = matches!(c, '\n' | '\r' | '\t');
            let keep = !is_break || !last_break;
            last_break = is_break;
            keep.then_some(if is_break { ' ' } else { c })
        })
        .take(limit)
        .collect()
}

#[derive(Deserialize)]
struct IndexRow<'a> {
    id: &'a str,
    thread_name: String,
}

fn index_title(file: &mut File, session: &str) -> io::Result<Option<String>> {
    // Renames append to this index. Search from the end and join lines crossing block boundaries.
    let mut end = file.seek(SeekFrom::End(0))?;
    let mut remainder = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(16_384);
        file.seek(SeekFrom::Start(start))?;
        let mut chunk = vec![0; (end - start) as usize];
        file.read_exact(&mut chunk)?;
        chunk.append(&mut remainder);
        let mut lines = chunk.rsplit(|b| *b == b'\n').peekable();
        while let Some(line) = lines.next() {
            if start > 0 && lines.peek().is_none() {
                remainder.extend_from_slice(line);
                break;
            }
            if let Ok(row) = serde_json::from_slice::<IndexRow>(line)
                && row.id == session
                && !row.thread_name.is_empty()
            {
                return Ok(Some(one_line(&row.thread_name, 200)));
            }
        }
        end = start;
    }
    Ok(None)
}

fn codex_title(session: &str) -> Option<String> {
    let home = variable("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| variable("HOME").map(|p| Path::new(&p).join(".codex")))?;
    let mut index = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(home.join("session_index.jsonl"))
        .ok()?;
    if !index.metadata().ok()?.is_file() {
        return None;
    }
    index_title(&mut index, session).ok().flatten()
}

fn pid_terminal(pid: i32) -> (Option<String>, Option<String>) {
    if pid < 1 {
        return (None, None);
    }
    let output = Command::new("/bin/ps")
        .args(["-o", "lstart=,tty=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = output else {
        return (None, None);
    };
    let fields = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    if !out.status.success() || fields.len() != 6 {
        return (None, None);
    }
    let tty = match fields[5].as_str() {
        "?" | "??" | "-" => None,
        name if name.starts_with("/dev/") => Some(name.to_owned()),
        name => Some(format!("/dev/{name}")),
    };
    (Some(fields[..5].join(" ")), tty)
}

fn profile_metadata(
    agent: &str,
    session: &str,
    transcript: Option<&str>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    use std::os::unix::fs::MetadataExt;
    let (var, default) = match agent {
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude"),
        "codex" => ("CODEX_HOME", ".codex"),
        _ => return (None, None),
    };
    let configured = variable(var).map(PathBuf::from);
    if configured.is_none() && transcript.is_none() {
        return (None, None);
    }
    let home = configured
        .clone()
        .or_else(|| variable("HOME").map(|p| Path::new(&p).join(default)));
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let Some(root) = home
        .filter(|p| p.is_absolute() && p.metadata().is_ok_and(|m| m.is_dir() && m.uid() == euid))
    else {
        return (None, None);
    };
    let transcript = transcript
        .map(Path::new)
        .filter(|p| {
            if !p.is_absolute()
                || session.is_empty()
                || !session
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            {
                return false;
            }
            let Ok(relative) = p.strip_prefix(&root) else {
                return false;
            };
            if !relative
                .components()
                .all(|v| matches!(v, std::path::Component::Normal(_)))
            {
                return false;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let layout = if agent == "claude" {
                relative.starts_with("projects") && name == format!("{session}.jsonl")
            } else {
                (relative.starts_with("sessions") || relative.starts_with("archived_sessions"))
                    && name.starts_with("rollout-")
                    && (name.ends_with(&format!("{session}.jsonl"))
                        || (name.contains(&format!("{session}_")) && name.ends_with(".jsonl")))
            };
            // The launch agent supplied this path. A missing or foreign-owned file is no evidence.
            let data_root = relative
                .components()
                .next()
                .map(|c| root.join(c))
                .and_then(|r| r.canonicalize().ok());
            let contained = data_root
                .zip(p.canonicalize().ok())
                .is_some_and(|(root, p)| p.starts_with(root));
            layout && contained && p.metadata().is_ok_and(|m| m.is_file() && m.uid() == euid)
        })
        .map(Path::to_path_buf);
    (configured.map(|_| root), transcript)
}

fn hook_record(agent: &str, payload: Payload, ts: i64, pid: i32) -> Option<Value> {
    let event = payload.hook_event_name.as_deref().unwrap_or("unknown");
    if payload.agent_id.is_some() && !matches!(event, "SubagentStart" | "SubagentStop") {
        return None;
    }
    let session = payload.session_id.as_deref().unwrap_or("");
    let title = match payload.session_title {
        Some(Value::String(title)) if agent != "codex" || !title.is_empty() => Some(title),
        _ if agent == "codex" && !session.is_empty() => codex_title(session),
        _ => None,
    };
    let (start, tty) = if event == "SessionStart" {
        pid_terminal(pid)
    } else {
        (None, None)
    };
    let tmux_socket = variable("TMUX").and_then(|s| {
        let mut socket = s.as_str();
        for _ in 0..2 {
            if let Some((path, _)) = socket.rsplit_once(',') {
                socket = path;
            }
        }
        (!socket.is_empty()).then(|| socket.to_owned())
    });
    let mut record = json!({
        "v":1,"ts":ts,"agent":agent,"agent_pid":pid,"agent_start":start,"term":variable("TERM_PROGRAM"),
        "tmux":variable("TMUX_PANE"),"tmux_socket":tmux_socket,"tty":tty,"event":event,
        "source":payload.source,"agent_id":payload.agent_id,"session":session,"cwd":payload.cwd.unwrap_or_default(),
        "turn":payload.prompt_id.or(payload.turn_id),"model":payload.model,"title":title,"tool":payload.tool_name,
        "dur_ms":payload.duration_ms,"message":payload.last_assistant_message.as_deref().map(|v|one_line(v,120))
    });
    let (root, transcript) = profile_metadata(agent, session, payload.transcript_path.as_deref());
    if let Some(root) = root {
        record["agent_home"] = json!(root);
    }
    if let Some(transcript) = transcript {
        record["transcript_path"] = json!(transcript);
    }
    if event == "Notification"
        && let Some(kind) = payload.notification_type
    {
        record["notification_type"] = Value::String(kind);
    }
    Some(record)
}

// A child agent can inherit its parent's environment. Prefer the transcript
// layout, then the plugin runtime and finally the agent process markers.
fn agent_for(payload: &Payload) -> &'static str {
    let path = payload.transcript_path.as_deref().unwrap_or_default();
    if path.contains("/rollout-") || payload.hook_event_name.as_deref() == Some("Interrupt") {
        "codex"
    } else if path.contains("/projects/")
        || matches!(
            payload.hook_event_name.as_deref(),
            Some("Notification" | "StopFailure")
        )
    {
        "claude"
    } else if variable("PLUGIN_ROOT").is_some()
        || (variable("CLAUDE_PLUGIN_ROOT").is_none()
            && (variable("CODEX_THREAD_ID").is_some() || payload.turn_id.is_some()))
    {
        "codex"
    } else {
        "claude"
    }
}

fn capture(agent: &str, input: impl Read) -> io::Result<()> {
    let payload = serde_json::from_reader::<_, Payload>(BufReader::new(input))?;
    let agent = if agent == "auto" {
        agent_for(&payload)
    } else {
        agent
    };
    let (ts, day) = clock()?;
    // A non-exec wrapper supplies the agent PID. A direct hook uses its actual parent.
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    let pid = variable("AGENT_HOOK_AGENT_PID").map_or_else(|| parent, |s| s.parse().unwrap_or(0));
    if let Some(record) = hook_record(agent, payload, ts, pid) {
        append(&state_directory()?, &hostname()?, &day, &record)?;
    }
    Ok(())
}

/// Report the neutral hook decision even for malformed input, storage errors and suppressed subagent calls.
pub fn hook(agent: &str) {
    let _ = capture(agent, io::stdin().lock());
    let _ = io::stdout().lock().write_all(b"{}\n");
}

/// The end bridge is an ordinary command. Its caller reports any diagnostic and exits with status 2.
pub fn run_end(session: &str) -> Result<(), String> {
    let prefix = "rc-troll end bridge";
    if session.is_empty() {
        return Err(format!(
            "{prefix}: usage: rc-troll run-end <agent-session-id>"
        ));
    }
    if !session.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(format!("{prefix}: session id is not a uuid: {session}"));
    }
    if session.len() != 36 {
        return Err(format!(
            "{prefix}: session id is not 36 characters: {session}"
        ));
    }
    let write = || -> io::Result<()> {
        let (ts, day) = clock()?;
        append(
            &state_directory()?,
            &hostname()?,
            &day,
            &json!({"ts":ts,"event":"RunEnd","session":session}),
        )
    };
    write().map_err(|e| format!("{prefix}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn hook_records_only_allowlisted_fields_and_explicit_notifications() {
        let data = json!({"hook_event_name":"Notification","session_id":"s","turn_id":"turn","prompt_id":"prompt",
            "agent_pid":999,"permission_decision":"allow","message":"private notification body","prompt":"secret",
            "tool_input":{"password":"secret"},"notification_type":"permission_prompt","last_assistant_message":"hello\r\n\tworld"});
        let record = hook_record("claude", serde_json::from_value(data).unwrap(), 100, 45).unwrap();
        assert_eq!(record["message"], "hello world");
        assert_eq!(record["agent_pid"], 45);
        assert_eq!(record["turn"], "prompt");
        assert_eq!(record["notification_type"], "permission_prompt");
        for name in ["permission_decision", "tool_input", "prompt"] {
            assert!(record.get(name).is_none());
        }
        let data =
            serde_json::from_value(json!({"hook_event_name":"PostToolUse","agent_id":"child"}))
                .unwrap();
        assert!(hook_record("claude", data, 100, 1).is_none());
        let data = serde_json::from_value(
            json!({"hook_event_name":"SubagentStop","agent_id":"child","session_id":"s"}),
        )
        .unwrap();
        let child = hook_record("claude", data, 101, 1).unwrap();
        assert_eq!(child["agent_id"], "child");
        assert!(child.get("notification_type").is_none());
    }

    #[test]
    fn index_reads_the_last_matching_name_across_a_block_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("names");
        let desired = "一\n二\t三".repeat(80);
        let row = json!({"id":"s","thread_name":desired}).to_string();
        // The last 16 KiB starts inside this matching record, followed by invalid and unrelated rows.
        let before = b"{\"id\":\"s\",\"thread_name\":\"old\"}\n";
        let mut bytes = before.to_vec();
        bytes.extend(row.as_bytes());
        bytes.extend(b"\n");
        bytes.extend(
            json!({"id":"other","thread_name":"a".repeat(16000)})
                .to_string()
                .bytes(),
        );
        bytes.extend(b"\nnot json\n{\"id\":\"s\",\"thread_name\":null}\n");
        fs::write(&file, bytes).unwrap();
        let mut stream = File::open(&file).unwrap();
        assert_eq!(
            index_title(&mut stream, "s").unwrap(),
            Some(one_line(&desired, 200))
        );
        assert_eq!(index_title(&mut stream, "absent").unwrap(), None);
    }

    #[test]
    fn concurrent_appends_preserve_json_lines_and_create_private_files() {
        let root = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(17));
        thread::scope(|scope| {
            for id in 0..16 {
                let root = root.path();
                let start = barrier.clone();
                scope.spawn(move || {
                    start.wait();
                    append(root, "local", "2026-01-02", &json!({"id":id})).unwrap();
                });
            }
            barrier.wait();
        });
        let hosts = root.path().join("hosts");
        let log = hosts.join("local-2026-01-02.jsonl");
        assert_eq!(
            hosts.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(log.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let data = fs::read_to_string(log).unwrap();
        let ids: HashSet<_> = data
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["id"]
                    .as_i64()
                    .unwrap()
            })
            .collect();
        assert_eq!(data.lines().count(), 16);
        assert_eq!(ids.len(), 16);
    }

    #[test]
    fn run_end_rejects_invalid_identifiers_before_touching_storage() {
        assert!(run_end("").unwrap_err().contains("usage:"));
        assert!(run_end("abc").unwrap_err().contains("36 characters"));
        assert!(run_end("../bad").unwrap_err().contains("not a uuid"));
    }
}
