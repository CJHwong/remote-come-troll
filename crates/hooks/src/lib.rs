#![warn(clippy::undocumented_unsafe_blocks)]
//! The hook response stays independent of storage failures. The orchestrator end bridge reports failures.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    ffi::CStr,
    fs::{DirBuilder, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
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
    tool_input: Option<Value>,
    duration_ms: Option<serde_json::Number>,
    last_assistant_message: Option<String>,
    notification_type: Option<String>,
    background_tasks: Option<Value>,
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

fn clock() -> io::Result<i64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    Ok(now as i64)
}

/// The calendar date in the time zone of this machine.
fn local_date(ts: i64) -> io::Result<String> {
    let time = ts as libc::time_t;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: time and the MaybeUninit pointer are valid for the call.
    if unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: localtime_r returned a non-null pointer, so tm is initialized.
    let tm = unsafe { tm.assume_init() };
    Ok(format!(
        "{:04}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday
    ))
}

/// Two places on Earth are never more than two dates apart.
const ZONE_SPAN_SECONDS: i64 = 2 * 86400;

/// The day whose log takes an event of `host` now. The readers order events by file name first,
/// so after a trip to an earlier time zone the newest log goes on until the date catches up.
/// A log from further ahead comes from a wrong clock, and it must not hold every later event.
pub fn log_day(hosts: &Path, host: &str, now: i64) -> io::Result<String> {
    let today = local_date(now)?;
    let latest = local_date(now + ZONE_SPAN_SECONDS)?;
    let prefix = format!("{host}-");
    let day_of = |name: &str| {
        let day = name.strip_prefix(&prefix)?.strip_suffix(".jsonl")?;
        is_date(day).then(|| day.to_owned())
    };
    let newest = std::fs::read_dir(hosts)
        .into_iter()
        .flatten()
        .filter_map(|entry| day_of(entry.ok()?.file_name().to_str()?))
        .filter(|day| *day <= latest)
        .max();
    Ok(newest.map_or(today.clone(), |day| day.max(today)))
}

fn is_date(text: &str) -> bool {
    let fits = |(at, byte): (usize, u8)| match at {
        4 | 7 => byte == b'-',
        _ => byte.is_ascii_digit(),
    };
    text.len() == 10 && text.bytes().enumerate().all(fits)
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
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(hosts.join(format!("{host}-{day}.jsonl")))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("event log is not a regular file"));
    }
    // A crash or a full disk can cut the last line. Close it, or it takes this record with it.
    let mut bytes = if ends_inside_a_line(&file)? {
        vec![b'\n']
    } else {
        Vec::new()
    };
    serde_json::to_writer(&mut bytes, record)?;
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

fn ends_inside_a_line(file: &File) -> io::Result<bool> {
    let size = file.metadata()?.len();
    let mut last = [b'\n'];
    if size > 0 {
        file.read_exact_at(&mut last, size - 1)?;
    }
    Ok(last[0] != b'\n')
}

fn save(ts: i64, record: &Value) -> io::Result<()> {
    let (root, host) = (state_directory()?, hostname()?);
    let day = log_day(&root.join("hosts"), &host, ts)?;
    append(&root, &host, &day, record)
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

/// Whether the agent writes the conversation of this session to a file with this path.
fn expected_layout(agent: &str, session: &str, relative: &Path) -> bool {
    let name = relative.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match agent {
        "claude" => relative.starts_with("projects") && name == format!("{session}.jsonl"),
        "pi" => relative.starts_with("sessions") && name.ends_with(&format!("_{session}.jsonl")),
        _ => {
            (relative.starts_with("sessions") || relative.starts_with("archived_sessions"))
                && name.starts_with("rollout-")
                && (name.ends_with(&format!("{session}.jsonl"))
                    || (name.contains(&format!("{session}_")) && name.ends_with(".jsonl")))
        }
    }
}

/// The agent supplied this path. A missing or foreign-owned file is no evidence.
fn own_transcript(agent: &str, root: &Path, session: &str, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // `pi --session-id` also takes a dot inside the name.
    let in_id = |c: u8| {
        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-') || (agent == "pi" && c == b'.')
    };
    if !path.is_absolute() || session.is_empty() || !session.bytes().all(in_id) {
        return false;
    }
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut parts = relative.components();
    let data_root = parts.clone().next().map(|part| root.join(part));
    if !parts.all(|part| matches!(part, std::path::Component::Normal(_))) {
        return false;
    }
    let contained = data_root
        .and_then(|folder| folder.canonicalize().ok())
        .zip(path.canonicalize().ok())
        .is_some_and(|(folder, file)| file.starts_with(folder));
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    expected_layout(agent, session, relative)
        && contained
        && path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.uid() == euid)
}

/// The home that the user chose for Pi. Pi opens a `~` itself when the shell left it there.
pub fn pi_home(chosen: &Path, user_home: &Path) -> PathBuf {
    let inside = chosen.strip_prefix("~").map(|rest| user_home.join(rest));
    inside.unwrap_or_else(|_| chosen.to_owned())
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
        "pi" => ("PI_CODING_AGENT_DIR", ".pi/agent"),
        _ => return (None, None),
    };
    let user_home = variable("HOME").map(PathBuf::from).unwrap_or_default();
    let configured = variable(var).map(PathBuf::from).map(|chosen| match agent {
        "pi" => pi_home(&chosen, &user_home),
        _ => chosen,
    });
    if configured.is_none() && transcript.is_none() {
        return (None, None);
    }
    let home = configured
        .clone()
        .unwrap_or_else(|| user_home.join(default));
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let Some(root) = Some(home)
        .filter(|p| p.is_absolute() && p.metadata().is_ok_and(|m| m.is_dir() && m.uid() == euid))
    else {
        return (None, None);
    };
    let transcript = transcript
        .map(Path::new)
        .filter(|path| own_transcript(agent, &root, session, path))
        .map(Path::to_path_buf);
    (configured.map(|_| root), transcript)
}

fn count_questions(input: &Value) -> Option<u32> {
    let count = input.get("questions")?.as_array()?.len();
    (count > 0).then(|| u32::try_from(count).unwrap_or(u32::MAX))
}

/// Keep the number of queued questions, never their text or choices.
fn queued_questions(tool: Option<&str>, input: Option<&Value>) -> Option<u32> {
    if tool != Some("request_user_input_async") {
        return None;
    }
    match input? {
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .as_ref()
            .and_then(count_questions),
        value => count_questions(value),
    }
}

/// Keep the number of tasks that still run, never their commands. A subagent has its own events.
fn running_tasks(tasks: Option<&Value>) -> Option<usize> {
    let runs = |task: &&Value| task["status"] == "running" && task["type"] != "subagent";
    Some(tasks?.as_array()?.iter().filter(runs).count())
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
    let questions = queued_questions(payload.tool_name.as_deref(), payload.tool_input.as_ref());
    let mut record = json!({
        "v":1,"ts":ts,"agent":agent,"agent_pid":pid,"agent_start":start,"term":variable("TERM_PROGRAM"),
        "tmux":variable("TMUX_PANE"),"tmux_socket":tmux_socket,"tty":tty,"event":event,
        "source":payload.source,"agent_id":payload.agent_id,"session":session,"cwd":payload.cwd.unwrap_or_default(),
        "turn":payload.prompt_id.or(payload.turn_id),"model":payload.model,"title":title,"tool":payload.tool_name,
        "dur_ms":payload.duration_ms,"message":payload.last_assistant_message.as_deref().map(|v|one_line(v,120))
    });
    if let Some(count) = questions {
        record["questions"] = json!(count);
    }
    if let Some(count) = running_tasks(payload.background_tasks.as_ref()) {
        record["tasks"] = json!(count);
    }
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
    if path.contains("/rollout-") {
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

/// Whether the recorded event starts a session that a person sees in a tmux pane. The web console
/// shows no other one, so only this one can ask.
fn capture(agent: &str, input: impl Read) -> io::Result<bool> {
    let payload = serde_json::from_reader::<_, Payload>(BufReader::new(input))?;
    let agent = if agent == "auto" {
        agent_for(&payload)
    } else {
        agent
    };
    let ts = clock()?;
    // A non-exec wrapper supplies the agent PID. A direct hook uses its actual parent.
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    let pid = variable("AGENT_HOOK_AGENT_PID").map_or_else(|| parent, |s| s.parse().unwrap_or(0));
    let Some(record) = hook_record(agent, payload, ts, pid) else {
        return Ok(false);
    };
    save(ts, &record)?;
    let in_a_pane = record["tmux"].is_string() && record["tty"].is_string();
    Ok(record["event"] == "SessionStart" && in_a_pane)
}

/// Report the neutral hook decision even for malformed input, storage errors and suppressed subagent calls.
/// The model of a new session also reads the note, if there is one.
pub fn hook(agent: &str, note: impl FnOnce() -> Option<&'static str>) {
    let starts = capture(agent, io::stdin().lock()).unwrap_or(false);
    let reply = match starts.then(note).flatten() {
        Some(text) => json!({
            "hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":text}
        }),
        None => json!({}),
    };
    let _ = writeln!(io::stdout().lock(), "{reply}");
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
        let ts = clock()?;
        save(ts, &json!({"ts":ts,"event":"RunEnd","session":session}))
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
    fn a_codex_question_count_keeps_only_the_number() {
        let data = json!({
            "hook_event_name": "PreToolUse", "tool_name": "request_user_input_async",
            "tool_input": {"questions": [
                {"title": "secret color", "options": []},
                {"title": "secret food", "options": []}
            ]}
        });
        let record = hook_record("codex", serde_json::from_value(data).unwrap(), 100, 45).unwrap();
        assert_eq!(record["questions"], 2);
        assert!(record.get("tool_input").is_none());
        assert!(!record.to_string().contains("secret"));
        let data = json!({
            "hook_event_name": "PreToolUse", "tool_name": "request_user_input_async",
            "tool_input": "{\"questions\": [{}, {}]}"
        });
        let record = hook_record("codex", serde_json::from_value(data).unwrap(), 100, 45).unwrap();
        assert_eq!(record["questions"], 2);
        let data = json!({
            "hook_event_name": "PreToolUse", "tool_name": "request_user_input_async",
            "tool_input": {"questions": "secret"}
        });
        let record = hook_record("codex", serde_json::from_value(data).unwrap(), 100, 45).unwrap();
        assert!(record.get("questions").is_none());
    }

    #[test]
    fn a_stop_keeps_only_the_number_of_running_tasks() {
        let stop = |tasks: Value| {
            let data = json!({"hook_event_name":"Stop","session_id":"s","background_tasks":tasks});
            hook_record("claude", serde_json::from_value(data).unwrap(), 100, 45).unwrap()
        };
        // Copied from the hook input of Claude Code 2.1.358, with one ended task added.
        let record = stop(json!([
            {"id":"a7","type":"subagent","status":"running","description":"secret","agent_type":"general-purpose"},
            {"id":"b1","type":"shell","status":"running","description":"secret","command":"secret"},
            {"id":"b2","type":"shell","status":"completed","command":"secret"}
        ]));
        assert_eq!(record["tasks"], 1);
        assert!(!record.to_string().contains("secret"));
        assert_eq!(stop(json!([]))["tasks"], 0);
        assert!(stop(json!("unexpected")).get("tasks").is_none());
        assert!(stop(Value::Null).get("tasks").is_none());
    }

    #[test]
    fn pi_keeps_only_the_path_of_its_own_session_file() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("agent");
        let folder = root.join("sessions/--example--");
        fs::create_dir_all(&folder).unwrap();
        let name = "2026-01-02T03-04-05-006Z_made-up.id.jsonl";
        let own = |path: &Path, id: &str| own_transcript("pi", &root, id, path);
        let file = folder.join(name);
        assert!(!own(&file, "made-up.id"), "a file that is not there yet");
        fs::write(&file, "{}").unwrap();
        assert!(own(&file, "made-up.id"));
        assert!(!own(&file, "other"), "the id of another session");
        assert!(!own(&file, "id"), "only the end of an id");
        assert!(!own(&file, ""), "no id");
        let outside = [home.path().join(name), root.join(name)];
        for path in &outside {
            fs::write(path, "{}").unwrap();
            assert!(!own(path, "made-up.id"), "{}", path.display());
        }
        let link = folder.join("2026_linked.jsonl");
        std::os::unix::fs::symlink(&outside[0], &link).unwrap();
        assert!(!own(&link, "linked"), "a link that leaves the folder");
        let directory = folder.join("2026_folder.jsonl");
        fs::create_dir(&directory).unwrap();
        assert!(!own(&directory, "folder"), "not a regular file");
    }

    #[test]
    fn a_tilde_in_the_home_of_pi_is_the_home_of_the_user() {
        let home = |chosen| pi_home(Path::new(chosen), Path::new("/Users/example"));
        assert_eq!(home("~/other"), Path::new("/Users/example/other"));
        assert_eq!(home("/srv/pi"), Path::new("/srv/pi"));
        for name in ["~else/other", "other", "a/~/other"] {
            assert_eq!(home(name), Path::new(name));
        }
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
    fn the_newest_log_of_this_host_takes_the_event_unless_its_date_is_impossible() {
        let hosts = tempfile::tempdir().unwrap();
        let now = clock().unwrap();
        let (today, tomorrow) = (local_date(now), local_date(now + 86400));
        let (today, tomorrow) = (today.unwrap(), tomorrow.unwrap());
        let day = || log_day(hosts.path(), "desk", now).unwrap();
        let add = |name: String| fs::write(hosts.path().join(name), "").unwrap();
        assert_eq!(
            log_day(&hosts.path().join("none"), "desk", now).unwrap(),
            today
        );
        for other in [
            "desk-2000-01-01",
            "desk-2099-01-01",
            "desk-9",
            "desk-zzzz-zz-zz",
        ] {
            add(format!("{other}.jsonl"));
        }
        add(format!("desk-two-{tomorrow}.jsonl"));
        assert_eq!(day(), today);
        add(format!("desk-{tomorrow}.jsonl"));
        assert_eq!(day(), tomorrow);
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
