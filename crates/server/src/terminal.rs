//! Terminal actions always resolve their destination on the server.
use crate::{
    config::Config,
    discovery::{Discovery, Lookup, Scope, Session},
    error::ApiError,
    images::{self, Attachment},
    transcripts::Store,
    transport::Host,
};
use rc_troll_core::{
    l1_entities::{
        failure::{Failure, Kind},
        input_box::View,
        message::{Input, valid_input},
        safety::Safety,
    },
    l2_use_cases::{
        answer_question::{Reply, answer_question},
        boundaries::{Look, TerminalGateway},
        open_terminal::open_terminal,
        read_screen::read_screen,
        requests::Requests,
        send_message::{Message, send_message},
    },
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

mod gateways;
pub mod messages;
pub mod open_tasks;
use gateways::Gateways;

/// Shared by every client, so a repeat from another tab is still a repeat.
static REQUESTS: LazyLock<Requests> = LazyLock::new(Requests::default);

const PANE_FORMAT: &str = "#{pane_id}\t#{pane_pid}\t#{pane_title}\t#{pane_current_path}\t#{session_name}:#{window_index}.#{pane_index}\t#{@window_sidebar_seen}";

const PROMPT_KEYS: [&str; 10] = [
    "1", "2", "3", "y", "n", "Enter", "Escape", "Tab", "Up", "Down",
];

#[derive(Debug, Clone, Default)]
pub struct Pane {
    pub pane_id: String,
    pub pane_pid: i32,
    pub title: String,
    pub cwd: String,
    pub target: String,
    pub seen: String,
}
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub started: String,
    /// Process start as a Unix second, derived from `ps -o etime=`. It is the
    /// second identity that makes PID reuse visible.
    pub start_epoch: Option<i64>,
    pub pid: i32,
    pub ppid: i32,
    pub stat: String,
    pub comm: String,
}

/// Parse BSD `etime`: `[[dd-]hh:]mm:ss`.
fn elapsed_seconds(text: &str) -> Option<i64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<i64>().ok()?, clock),
        None => (0, text),
    };
    let parts: Vec<i64> = clock
        .split(':')
        .map(|part| part.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (0, *minutes, *seconds),
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        _ => return None,
    };
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some(days * 86_400 + hours * 3_600 + minutes * 60 + seconds)
}

fn tmux_error(message: impl Into<String>) -> Failure {
    Failure::new(Kind::Broken, "tmux", message)
}

async fn tmux(
    host: &Host,
    binary: &str,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<String, String> {
    tmux_attempt(host, binary, args, input)
        .await
        .map_err(|failure| failure.message)
}

/// Why a tmux command failed. `refused` is true only when tmux itself answered with
/// an error, so the command did nothing. A timeout or a broken SSH link can fail
/// after tmux already acted.
struct TmuxFailure {
    refused: bool,
    message: String,
}

async fn tmux_attempt(
    host: &Host,
    binary: &str,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<String, TmuxFailure> {
    let cmd: Vec<&str> = std::iter::once(binary)
        .chain(args.iter().copied())
        .collect();
    let seconds = if matches!(host, Host::Local) { 6 } else { 15 };
    let result = host
        .run(&cmd, input, seconds)
        .await
        .map_err(|message| TmuxFailure {
            refused: false,
            message,
        })?;
    if result.status.success() {
        return Ok(String::from_utf8_lossy(&result.stdout).into_owned());
    }
    // ssh exits with 255 for its own failures. Any other exit code came from tmux.
    let refused = matches!(host, Host::Local) || result.status.code() != Some(255);
    let error = String::from_utf8_lossy(&result.stderr);
    let message = if error.trim().is_empty() {
        format!("tmux {} failed", args[0])
    } else {
        error.trim().to_owned()
    };
    Err(TmuxFailure { refused, message })
}

/// The sidebar keeps the last seen place in this option of the pane. Tests hold rows with
/// invented pane numbers, so a unit test must not reach the tmux server of the user.
pub async fn mark_seen(host: &Host, binary: &str, pane: &str, marker: &str) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    check_pane(pane).map_err(|failure| failure.message)?;
    let option = [
        "set-option",
        "-p",
        "-t",
        pane,
        "@window_sidebar_seen",
        marker,
    ];
    tmux(host, binary, &option, None).await.map(drop)
}

pub async fn list_panes(host: &Host, binary: &str) -> Result<HashMap<String, Pane>, String> {
    let listing = match tmux(host, binary, &["list-panes", "-a", "-F", PANE_FORMAT], None).await {
        Ok(listing) => listing,
        Err(error)
            if ["no server running", "no current", "error connecting"]
                .iter()
                .any(|missing| error.to_lowercase().contains(missing)) =>
        {
            return Ok(HashMap::new());
        }
        Err(error) => return Err(error),
    };
    Ok(listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let pane = Pane {
                pane_id: fields.next()?.into(),
                pane_pid: fields.next()?.parse().ok()?,
                title: fields.next()?.into(),
                cwd: fields.next()?.into(),
                target: fields.next()?.into(),
                seen: fields.next().unwrap_or_default().into(),
            };
            Some((pane.pane_id.clone(), pane))
        })
        .collect())
}

pub async fn process_table(host: &Host) -> Result<HashMap<i32, Proc>, String> {
    let ps = host
        .run(
            // The hook records start times in this locale, and callers compare the words.
            &[
                "env",
                "LC_ALL=C",
                "ps",
                "-ax",
                "-o",
                "pid=,ppid=,stat=,lstart=,etime=,comm=",
            ],
            None,
            10,
        )
        .await?;
    if !ps.status.success() {
        return Err(format!(
            "could not read processes: {}",
            String::from_utf8_lossy(&ps.stderr).trim()
        ));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    Ok(String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let stat = fields.next()?.into();
            let started = fields.by_ref().take(5).collect::<Vec<_>>().join(" ");
            let elapsed = elapsed_seconds(fields.next()?)?;
            let proc = Proc {
                started,
                start_epoch: Some(now.saturating_sub(elapsed)),
                pid,
                ppid,
                stat,
                comm: fields.collect::<Vec<_>>().join(" "),
            };
            Some((proc.pid, proc))
        })
        .collect())
}

/// Every process with its whole command line. The columns of `process_table` cannot hold it,
/// because an argument can have spaces.
async fn command_lines(host: &Host) -> Result<Vec<(i32, String)>, String> {
    let ps = host
        .run(&["ps", "-ax", "-ww", "-o", "pid=,args="], None, 10)
        .await?;
    if !ps.status.success() {
        return Err(format!(
            "could not read command lines: {}",
            String::from_utf8_lossy(&ps.stderr).trim()
        ));
    }
    let line = |line: &str| {
        let (pid, command) = line.trim_start().split_once(' ')?;
        Some((pid.parse().ok()?, command.trim().to_owned()))
    };
    Ok(String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter_map(line)
        .collect())
}

pub fn is_descendant(table: &HashMap<i32, Proc>, mut pid: i32, ancestor: i32) -> bool {
    for _ in 0..24 {
        if pid <= 0 {
            return false;
        }
        if pid == ancestor {
            return true;
        }
        let Some(proc) = table.get(&pid) else {
            return false;
        };
        if proc.ppid == pid {
            return false;
        }
        pid = proc.ppid;
    }
    false
}

fn unix_seconds(value: i64) -> i64 {
    if value > 10_000_000_000 {
        value / 1000
    } else {
        value
    }
}

fn checked_owner<'a>(
    pane: &str,
    session: &Session,
    panes: &HashMap<String, Pane>,
    procs: &'a HashMap<i32, Proc>,
) -> Result<&'a Proc, Failure> {
    let (agent_pid, started_at) = (session.agent_pid, session.started_at);
    let pane = panes
        .get(pane)
        .ok_or_else(|| Failure::stale("the tmux pane is gone"))?;
    let Some(agent) = procs.get(&agent_pid) else {
        return Err(Failure::stale("the pane no longer holds this agent"));
    };
    if agent.stat.starts_with('Z') || !is_descendant(procs, agent_pid, pane.pane_pid) {
        return Err(Failure::stale("the pane no longer holds this agent"));
    }
    // The process start time from the discovery scan names one process. A recycled
    // PID or a new agent in a reused pane has a different start time.
    if !session.process_started.is_empty() {
        if agent.started != session.process_started {
            return Err(Failure::stale(
                "the agent process is not the one this session started",
            ));
        }
        return Ok(agent);
    }
    // A row without a scanned start time, such as one from an older cache, falls back to
    // the registry time. Discovery times are milliseconds; process times are seconds.
    // Allow two minutes for clock and registry rounding.
    if let Some(started_at) = started_at {
        let expected = unix_seconds(started_at);
        if agent
            .start_epoch
            .is_none_or(|actual| (actual - expected).abs() > 120)
        {
            return Err(Failure::stale(
                "the agent process is not the one this session started",
            ));
        }
    }
    Ok(agent)
}

/// The process of the agent, if the pane still holds it.
async fn verify_owner(host: &Host, binary: &str, session: &Session) -> Result<Proc, Failure> {
    let (panes, procs) =
        tokio::try_join!(list_panes(host, binary), process_table(host)).map_err(tmux_error)?;
    checked_owner(&session.pane_id, session, &panes, &procs).cloned()
}

/// The same, and fail also when another program takes the text.
async fn verify_reader(host: &Host, binary: &str, session: &Session) -> Result<(), Failure> {
    let (panes, procs, commands) = tokio::try_join!(
        list_panes(host, binary),
        process_table(host),
        command_lines(host)
    )
    .map_err(tmux_error)?;
    let agent = checked_owner(&session.pane_id, session, &panes, &procs)?;
    reads_the_pane(agent)?;
    has_no_editor(session, &procs, &commands)
}

/// Fail while the user writes a message in an editor that the agent opened. The editor is in the
/// same process group, so only its file tells it from the other children of the agent. It would
/// take the text as commands.
fn has_no_editor(
    session: &Session,
    procs: &HashMap<i32, Proc>,
    commands: &[(i32, String)],
) -> Result<(), Failure> {
    let Some(agent) = rc_troll_agents::find(&session.runtime) else {
        return Ok(());
    };
    let is_open = |(pid, command): &(i32, String)| {
        agent.is_editor(command) && is_descendant(procs, *pid, session.agent_pid)
    };
    if !commands.iter().any(is_open) {
        return Ok(());
    }
    Err(Failure::new(
        Kind::Conflict,
        "permission_prompt",
        "A message is open in an editor in this terminal (Ctrl+G). Save and close the editor there first.",
    ))
}

/// Fail if another program reads the pane: the shell after Ctrl+Z, or the agent that started this
/// one without a screen. `ps` marks the programs that may read their terminal with a plus.
fn reads_the_pane(agent: &Proc) -> Result<(), Failure> {
    if agent.stat.contains('+') && !agent.stat.starts_with('T') {
        return Ok(());
    }
    Err(Failure::new(
        Kind::Conflict,
        "permission_prompt",
        "This agent does not read its terminal now. If somebody pressed Ctrl+Z, type fg there first.",
    ))
}

fn destination<'a>(config: &'a Config, session: &Session) -> Result<(Host, &'a str), Failure> {
    if session.host.is_empty() || session.host == "Local" {
        return Ok((Host::local(), "tmux"));
    }
    let remote = config
        .remote
        .iter()
        .find(|r| r.name == session.host)
        .ok_or_else(|| {
            Failure::new(Kind::Conflict, "host", "this remote host is not configured")
        })?;
    Ok((Host::remote(&remote.name, &remote.ssh), &remote.tmux_bin))
}

/// The name becomes part of a tmux command, so it must be nothing but a pane ID.
fn check_pane(pane: &str) -> Result<(), Failure> {
    let digits = pane.strip_prefix('%').unwrap_or_default();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Failure::stale("the tmux pane has no valid ID"));
    }
    Ok(())
}

async fn capture(host: &Host, binary: &str, pane: &str, ansi: bool) -> Result<String, Failure> {
    check_pane(pane)?;
    let args = capture_command(pane, ansi);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    tmux(host, binary, &args, None).await.map_err(tmux_error)
}

fn capture_command(pane: &str, ansi: bool) -> [String; 7] {
    // A full-screen program draws on the alternate screen, which has no history. tmux
    // would put the older shell output above it, so ask for history only without one.
    // tmux decides within one call, so the program cannot change screens in between.
    let screen = format!("capture-pane -p {} -t {pane}", if ansi { "-e" } else { "" });
    let history = format!("{screen} -S {}", if ansi { "-40" } else { "-35" });
    let branch = ["if-shell", "-F", "-t", pane, "#{alternate_on}"].map(String::from);
    let [command, format, flag, target, condition] = branch;
    [command, format, flag, target, condition, screen, history]
}

/// The visible rows with the cursor, and the plain text. One tmux call gives both, so they
/// show one moment, and a remote machine needs one round trip.
async fn look(host: &Host, binary: &str, pane: &str) -> Result<Look, Failure> {
    check_pane(pane)?;
    let plain = capture_command(pane, false);
    let mut args = Vec::from(view_command(pane));
    args.push(";");
    args.extend(plain.iter().map(String::as_str));
    let answer = tmux(host, binary, &args, None).await.map_err(tmux_error)?;
    read_view(&answer)
        .map(|(view, rest)| Look {
            text: rest.into(),
            view,
        })
        .ok_or_else(|| tmux_error("tmux named no cursor"))
}

/// The visible rows and the cursor. One tmux call gives both, so they fit together.
async fn view(host: &Host, binary: &str, pane: &str) -> Result<View, Failure> {
    check_pane(pane)?;
    let answer = tmux(host, binary, &view_command(pane), None).await;
    let answer = answer.map_err(tmux_error)?;
    let shown = read_view(&answer).map(|(view, _)| view);
    shown.ok_or_else(|| tmux_error("tmux named no cursor"))
}

fn view_command(pane: &str) -> [&str; 12] {
    let place = "#{cursor_x} #{cursor_y} #{pane_in_mode} #{pane_height}";
    [
        "display-message",
        "-p",
        "-t",
        pane,
        place,
        ";",
        "capture-pane",
        "-p",
        "-e",
        "-N",
        "-t",
        pane,
    ]
}

/// Read the answer to `view_command`, and give what comes after its last row.
fn read_view(answer: &str) -> Option<(View, &str)> {
    let (place, screen) = answer.split_once('\n')?;
    let numbers: Vec<usize> = place.split(' ').flat_map(str::parse).collect();
    let [column, row, scrolled, height] = numbers[..] else {
        return None;
    };
    let rows: Vec<&str> = screen.split_inclusive('\n').take(height).collect();
    let length = rows.iter().map(|row| row.len()).sum();
    let view = View {
        rows: rows
            .iter()
            .map(|row| row.trim_end_matches(['\n', '\r']).to_owned())
            .collect(),
        cursor: (column, row),
        scrolled: scrolled != 0,
    };
    Some((view, &screen[length..]))
}

type PaneLocks = std::sync::Mutex<HashMap<(String, String), Weak<AsyncMutex<()>>>>;

async fn lock_pane(host: &str, pane: &str) -> OwnedMutexGuard<()> {
    static LOCKS: OnceLock<PaneLocks> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        let slot = locks.entry((host.into(), pane.into())).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let lock = Arc::new(AsyncMutex::new(()));
            *slot = Arc::downgrade(&lock);
            lock
        })
    };
    lock.lock_owned().await
}

/// Close every view that a person left open in the pane: older rows, a list of keys, the clock.
/// They can lie on top of each other. While one is open, tmux keeps each key for itself, and it
/// pastes several lines as if a person typed them one by one.
fn close_views(pane: &str) -> [String; 6] {
    let close = format!("copy-mode -q -t {pane}");
    ["if-shell", "-F", "-t", pane, "#{pane_in_mode}", &close].map(String::from)
}

async fn press_key(host: &Host, binary: &str, pane: &str, key: &str) -> Result<(), String> {
    check_pane(pane).map_err(|error| error.message)?;
    let close = close_views(pane);
    let mut args: Vec<&str> = close.iter().map(String::as_str).collect();
    args.extend([";", "send-keys", "-t", pane, key]);
    tmux(host, binary, &args, None).await.map(|_| ())
}

async fn write_text(
    host: &Host,
    binary: &str,
    pane: &str,
    text: &str,
    mode: Input,
) -> Result<(), Failure> {
    check_pane(pane)?;
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let buffer = format!(
        "rct-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let args = ["load-buffer", "-b", &buffer, "-"];
    let loaded = tmux(host, binary, &args, Some(text.as_bytes())).await;
    if let Err(message) = loaded {
        // A remote host can lose the connection after it saved the text.
        let _ = tmux(host, binary, &["delete-buffer", "-b", &buffer], None).await;
        return Err(tmux_error(message));
    }
    let close = close_views(pane);
    let paste = |flags: &[&'static str]| {
        let mut args: Vec<_> = close.iter().map(String::as_str).collect();
        args.extend([";", "paste-buffer"]);
        args.extend(flags);
        args.extend(["-d", "-b", &buffer, "-t", pane]);
        args
    };
    // Keep input off the shell command line. In typed mode tmux sends raw literal bytes.
    let flags: &[_] = match mode {
        Input::Typed => &["-r"],
        Input::Pasted => &["-p", "-r"],
        Input::Message => &["-p"],
    };
    let sent = tmux_attempt(host, binary, &paste(flags), None).await;
    if let Err(first) = sent {
        // Compatibility for chat on older tmux. Never retry an ambiguous transport failure.
        let unsupported = first.refused
            && (first.message.contains("unknown flag")
                || first.message.contains("unknown option")
                || first.message.contains("usage:"));
        let result = if mode == Input::Message && !text.contains('\n') && unsupported {
            tmux_attempt(host, binary, &paste(&[]), None)
                .await
                .map(|_| ())
        } else {
            Err(first)
        };
        if let Err(failure) = result {
            let _ = tmux(host, binary, &["delete-buffer", "-b", &buffer], None).await;
            // tmux refused the paste, so nothing reached the pane. Any other failure
            // may have pasted the text.
            return Err(if failure.refused {
                tmux_error(failure.message)
            } else {
                Failure::unconfirmed(&failure.message)
            });
        }
    }
    Ok(())
}

async fn stage_image(
    config: &Config,
    session: &Session,
    host: &Host,
    image: Attachment,
) -> Result<String, Failure> {
    let err = || {
        Failure::new(
            Kind::Broken,
            "attachment",
            "Could not save the image. Check the destination runtime in Integrations.",
        )
    };
    if matches!(host, Host::Local) {
        let path = tokio::task::spawn_blocking(move || {
            image
                .stage()?
                .into_temp_path()
                .keep()
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| err())?
        .map_err(|_| err())?;
        return path.into_os_string().into_string().map_err(|_| err());
    }
    let remote = config
        .remote
        .iter()
        .find(|r| r.name == session.host)
        .ok_or_else(err)?;
    let helper = format!("{}/bin/rc-troll", remote.state_dir.trim_end_matches('/'));
    let result = host
        .run(&[&helper, "store-image"], Some(&image.bytes), 20)
        .await
        .map_err(|_| err())?;
    if !result.status.success() {
        return Err(err());
    }
    let raw = std::str::from_utf8(&result.stdout)
        .map_err(|_| err())?
        .trim_end_matches('\n');
    let path = std::path::Path::new(raw);
    if !path.is_absolute()
        || raw.chars().any(char::is_control)
        || !path
            .parent()
            .is_some_and(|p| p.ends_with(".local/state/rc-troll/images"))
        || !images::is_image_name(path)
    {
        return Err(err());
    }
    Ok(raw.into())
}

/// Terminal keystrokes get this long. It ends before the browser's 15 second limit, so
/// the server, not a browser abort, decides what the user is told.
const INPUT_BUDGET: std::time::Duration = std::time::Duration::from_secs(12);

fn safety(config: &Config) -> Safety<'_> {
    Safety {
        refuse_on_prompt: config.safety.refuse_on_prompt,
        prompt_markers: &config.safety.prompt_markers,
        max_message_bytes: config.safety.max_message_bytes,
    }
}

pub async fn send(
    config: &Config,
    discovery: &Discovery,
    message: Message<'_, Attachment>,
) -> Result<Value, ApiError> {
    let gateways = Gateways::console(config, discovery);
    let request = message.request;
    send_message(&gateways, &safety(config), &REQUESTS, message).await?;
    Ok(json!({"ok":true, "requestId":request}))
}

pub async fn answer(
    config: &Config,
    discovery: &Discovery,
    store: &Store,
    reply: Reply<'_>,
) -> Result<Value, ApiError> {
    let gateways = Gateways::console(config, discovery);
    answer_question(&gateways, store, &REQUESTS, reply).await?;
    Ok(json!({"ok":true}))
}

pub async fn screen(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    host: Option<&str>,
    pane: Option<&str>,
) -> Result<Value, ApiError> {
    let gateways = Gateways::console(config, discovery);
    let screen = read_screen(&gateways, &safety(config), id, host, pane).await?;
    let session = &screen.session;
    Ok(
        json!({"text":screen.text,"prompt":screen.prompt,"paneId":session.pane,"id":session.row.session_id,"host":session.host}),
    )
}

// Only key names understood by the terminal keyboard UI may reach tmux's key parser.
fn special_key(key: &str) -> Option<&str> {
    let key = match key {
        "S-Tab" => "BTab",
        s => s,
    };
    let mut base = key;
    for prefix in ["C-", "M-", "S-"] {
        base = base.strip_prefix(prefix).unwrap_or(base);
    }
    let supported = matches!(
        base,
        "Escape"
            | "Left"
            | "Up"
            | "Down"
            | "Right"
            | "Enter"
            | "Tab"
            | "BTab"
            | "BSpace"
            | "DC"
            | "IC"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Space"
            | "F1"
            | "F2"
            | "F3"
            | "F4"
            | "F5"
            | "F6"
            | "F7"
            | "F8"
            | "F9"
            | "F10"
            | "F11"
            | "F12"
    );
    let chord = base.len() == 1
        && base != key
        && (base.as_bytes()[0].is_ascii_alphanumeric()
            || matches!(base, "[" | "]" | "\\" | "^" | "_" | "?" | "@"));
    (supported || chord || PROMPT_KEYS.contains(&key)).then_some(key)
}

pub async fn keys(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    key: &str,
    target: Option<(&str, &str)>,
) -> Result<Value, ApiError> {
    let key = if target.is_some() {
        special_key(key)
    } else {
        PROMPT_KEYS.contains(&key).then_some(key)
    }
    .ok_or_else(|| ApiError::new(400, "key", "unknown key"))?;
    let gateways = Gateways::console(config, discovery);
    let held = open_terminal(&gateways, id, target).await?;
    let terminal = &held.terminal;
    // A key without a terminal target exists only to answer an open prompt, so it
    // needs a visible prompt whatever the safety setting says.
    if target.is_none()
        && safety(config)
            .open_prompt(&gateways.look(terminal).await?)
            .is_none()
    {
        return Err(ApiError::new(409, "no_prompt", "no prompt is open"));
    }
    gateways.press(terminal, key).await.map_err(tmux_error)?;
    Ok(json!({"ok":true}))
}

pub async fn input(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    kind: &str,
    text: &str,
    target: (&str, &str),
) -> Result<Value, ApiError> {
    let mode = match kind {
        "text" => Input::Typed,
        "paste" => Input::Pasted,
        _ => return Err(ApiError::new(400, "input", "unknown terminal input kind")),
    };
    if text.len() > config.safety.max_message_bytes {
        return Err(ApiError::new(
            413,
            "too_large",
            "terminal input is too large",
        ));
    }
    if !valid_input(text, mode) {
        return Err(ApiError::new(
            400,
            "input",
            "terminal text contains an unsupported control character or is empty",
        ));
    }
    // Finish before the browser's 15 second limit. Once the write starts, a timeout
    // means the keys may have arrived.
    let written = std::sync::atomic::AtomicBool::new(false);
    let gateways = Gateways::console(config, discovery);
    let delivery = async {
        let held = open_terminal(&gateways, id, Some(target)).await?;
        written.store(true, Ordering::Relaxed);
        gateways.write(&held.terminal, text, mode).await
    };
    match tokio::time::timeout(INPUT_BUDGET, delivery).await {
        Ok(result) => result?,
        Err(_) if written.load(Ordering::Relaxed) => {
            return Err(Failure::unconfirmed("the terminal did not answer in time").into());
        }
        Err(_) => {
            return Err(ApiError::new(
                504,
                "timeout",
                "Not sent. The terminal did not answer in time.",
            ));
        }
    }
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_program::write_program;
    #[test]
    fn terminal_keys_accept_modifiers_without_passing_tmux_options_or_commands() {
        for key in [
            "C-c",
            "C-d",
            "C-Space",
            "S-Left",
            "M-x",
            "C-M-Left",
            "Backspace",
        ] {
            assert_eq!(special_key(key).is_some(), key != "Backspace");
        }
        assert_eq!(special_key("S-Tab"), Some("BTab"));
        for key in ["-X", "C-M-", "C-C-c", "M-C-x", ";", "Enter;", "run-shell"] {
            assert_eq!(special_key(key), None);
        }
    }
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    /// The locale belongs to the whole process, so this test starts itself again in
    /// another language instead of changing it under the other tests.
    #[tokio::test]
    async fn start_times_match_the_hook_in_every_language() {
        let child = "RC_TROLL_TEST_LANGUAGE";
        if std::env::var_os(child).is_none() {
            let name = "terminal::tests::start_times_match_the_hook_in_every_language";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(child, "1")
                .env("LC_ALL", "zh_TW.UTF-8")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{text}"
            );
            return;
        }
        let pid = std::process::id();
        let recorded = std::process::Command::new("ps")
            .env("LC_ALL", "C")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let recorded = String::from_utf8(recorded.stdout).unwrap();
        let table = process_table(&Host::local()).await.unwrap();
        let words: Vec<_> = recorded.split_whitespace().collect();
        assert_eq!(table[&(pid as i32)].started, words.join(" "));
    }

    #[test]
    fn process_elapsed_formats_are_parsed() {
        assert_eq!(elapsed_seconds("05:06"), Some(306));
        assert_eq!(elapsed_seconds("01:02:03"), Some(3_723));
        assert_eq!(
            elapsed_seconds("2-03:04:05"),
            Some(2 * 86_400 + 3 * 3_600 + 4 * 60 + 5)
        );
        assert_eq!(elapsed_seconds("bad"), None);
        assert_eq!(elapsed_seconds("01:99"), None);
        assert_eq!(elapsed_seconds("1-2-3"), None);
    }

    #[test]
    fn a_recycled_process_start_is_a_different_terminal_target() {
        let panes = HashMap::from([(
            "%1".into(),
            Pane {
                pane_id: "%1".into(),
                pane_pid: 100,
                ..Default::default()
            },
        )]);
        let procs = HashMap::from([(
            200,
            Proc {
                pid: 200,
                ppid: 100,
                stat: "S".into(),
                start_epoch: Some(1_000_000),
                ..Default::default()
            },
        )]);
        let row = |pid: i32, started_at: Option<i64>, process_started: &str| Session {
            pane_id: "%1".into(),
            agent_pid: pid,
            started_at,
            process_started: process_started.into(),
            ..Default::default()
        };
        checked_owner("%1", &row(200, Some(1_000_000), ""), &panes, &procs).unwrap();
        // The registry reports milliseconds. A PID reused after the recorded
        // start is not the process the session owns.
        assert_eq!(
            checked_owner("%1", &row(200, Some(99_000_000_000), ""), &panes, &procs)
                .unwrap_err()
                .code,
            "stale"
        );
        assert_eq!(
            checked_owner("%1", &row(200, Some(1_000_000_000), ""), &panes, &procs)
                .unwrap_err()
                .code,
            "stale"
        );
        assert!(checked_owner("%1", &row(201, None, ""), &panes, &procs).is_err());
    }

    #[test]
    fn an_open_editor_of_this_agent_takes_no_message() {
        let process = |pid, ppid| {
            let stat = "S+".into();
            let process = Proc {
                pid,
                ppid,
                stat,
                ..Default::default()
            };
            (pid, process)
        };
        // A shell can stand between the agent (200) and its editor. 300 is another agent.
        let procs = HashMap::from([
            process(200, 100),
            process(201, 200),
            process(202, 201),
            process(300, 100),
            process(301, 300),
        ]);
        let session = Session {
            runtime: "claude".into(),
            agent_pid: 200,
            ..Default::default()
        };
        let check = |pid, command: &str| {
            let refused = has_no_editor(&session, &procs, &[(pid, command.into())]);
            refused.map_err(|failure| failure.code)
        };
        let editor = "vim /tmp/claude-host-501/claude-prompt-22e8.md";
        assert_eq!(check(201, editor), Err("permission_prompt"));
        assert_eq!(check(202, editor), Err("permission_prompt"));
        assert_eq!(check(301, editor), Ok(()));
        assert_eq!(check(201, "caffeinate -i -t 300"), Ok(()));
    }

    /// T10. The scanned start time is exact. A new process in the same pane with the same
    /// PID, started a second later, is a different target even within the old tolerance.
    #[test]
    fn the_scanned_start_time_names_exactly_one_process() {
        let panes = HashMap::from([(
            "%1".into(),
            Pane {
                pane_id: "%1".into(),
                pane_pid: 100,
                ..Default::default()
            },
        )]);
        let procs = |started: &str| {
            HashMap::from([(
                200,
                Proc {
                    pid: 200,
                    ppid: 100,
                    stat: "S".into(),
                    started: started.into(),
                    start_epoch: Some(1_000_000),
                    ..Default::default()
                },
            )])
        };
        let row = Session {
            pane_id: "%1".into(),
            agent_pid: 200,
            started_at: Some(1_000_000),
            process_started: "Mon Dec 14 10:00:00 2026".into(),
            ..Default::default()
        };
        checked_owner("%1", &row, &panes, &procs("Mon Dec 14 10:00:00 2026")).unwrap();
        let later = procs("Mon Dec 14 10:00:01 2026");
        let replaced = checked_owner("%1", &row, &panes, &later);
        assert_eq!(replaced.unwrap_err().code, "stale");
        // A zombie or a missing pane is stale whatever the time says.
        let mut zombie = procs("Mon Dec 14 10:00:00 2026");
        zombie.get_mut(&200).unwrap().stat = "Z".into();
        assert!(checked_owner("%1", &row, &panes, &zombie).is_err());
        assert!(checked_owner("%2", &row, &panes, &procs("Mon Dec 14 10:00:00 2026")).is_err());
        let refusal = |stat: &str| {
            let mut procs = procs("Mon Dec 14 10:00:00 2026");
            procs.get_mut(&200).unwrap().stat = stat.into();
            let agent = checked_owner("%1", &row, &panes, &procs).unwrap();
            reads_the_pane(agent).err().map(|error| error.code)
        };
        for stat in ["S+", "Ssl+", "R+"] {
            assert_eq!(refusal(stat), None, "{stat}");
        }
        // The shell reads the pane after Ctrl+Z, also when `bg` lets the agent work on. The agent
        // still owns the pane, so the user can type `fg` there.
        for stat in ["T", "T+", "S"] {
            assert_eq!(refusal(stat), Some("permission_prompt"), "{stat}");
        }
    }

    /// E3: tmux refusing a paste means nothing reached the pane. A paste that times out
    /// may have reached it, so it is reported as uncertain, never as a plain failure.
    #[tokio::test]
    async fn a_paste_failure_says_whether_text_may_have_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let fake = |name: &str, paste: &str| {
            let path = dir.path().join(name);
            write_program(
                &path,
                &format!(
                    "#!/bin/sh\ncase \"$1\" in load-buffer) cat >/dev/null; exit 0;; if-shell) {paste};; *) exit 0;; esac\n"
                ),
            );
            path.to_string_lossy().into_owned()
        };
        let refused = fake("refused", "echo \"can't find pane: %9\" >&2; exit 1");
        let error = write_text(&Host::local(), &refused, "%9", "hi", Input::Pasted)
            .await
            .unwrap_err();
        assert_eq!(error.code, "tmux");
        let stuck = fake("stuck", "exec sleep 30");
        let error = write_text(&Host::local(), &stuck, "%9", "hi", Input::Pasted)
            .await
            .unwrap_err();
        assert_eq!(error.code, "unconfirmed");
    }

    struct Server {
        root: PathBuf,
        wrapper: String,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::process::Command::new(&self.wrapper)
                .arg("kill-server")
                .output();
            let _ = fs::remove_file(self.root.join("sock"));
            let _ = fs::remove_file(&self.wrapper);
            let _ = fs::remove_dir(&self.root);
        }
    }

    #[tokio::test]
    async fn only_current_owners_receive_terminal_input() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rct-test-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let server = Server {
            wrapper: dir.join("tmux").to_string_lossy().into_owned(),
            root: dir,
        };
        write_program(
            Path::new(&server.wrapper),
            &format!(
                "#!/bin/sh\nexec tmux -S {} \"$@\"\n",
                crate::transport::quote(&server.root.join("sock").to_string_lossy())
            ),
        );
        let host = Host::local();
        let binary = &server.wrapper;
        let input = "while IFS= read -r line; do printf 'ACK:%s\\n' \"$line\"; done";
        let id = tmux(
            &host,
            binary,
            &[
                "-f",
                "/dev/null",
                "new-session",
                "-dP",
                "-F",
                "#{pane_id}",
                "-s",
                "probe",
                input,
            ],
            None,
        )
        .await
        .unwrap();
        let id = id.trim();
        let panes = list_panes(&host, binary).await.unwrap();
        let pid = panes[id].pane_pid;
        let target = |pane: &str, pid: i32, process_started: &str| Session {
            pane_id: pane.into(),
            agent_pid: pid,
            process_started: process_started.into(),
            ..Default::default()
        };
        let scanned = process_table(&host).await.unwrap()[&pid].started.clone();
        let owner = verify_owner(&host, binary, &target(id, pid, &scanned)).await;
        reads_the_pane(&owner.unwrap()).unwrap();
        let error = verify_owner(&host, binary, &target(id, std::process::id() as i32, ""))
            .await
            .unwrap_err();
        assert_eq!(error.code, "stale");

        write_text(&host, binary, id, "quoted $input; 'check'", Input::Message)
            .await
            .unwrap();
        tmux(&host, binary, &["send-keys", "-t", id, "Enter"], None)
            .await
            .unwrap();
        let mut delivered = false;
        for _ in 0..20 {
            if capture(&host, binary, id, true)
                .await
                .unwrap()
                .contains("ACK:quoted $input; 'check'")
            {
                delivered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            delivered,
            "the terminal program must receive the exact text"
        );
        // A full-screen program hides the shell output before it. A plain program keeps it.
        let full = "echo OLD-SHELL; seq 60; printf '\\033[?1049h\\033[HFULL-SCREEN'; cat";
        let plain = "echo OLD-SHELL; seq 40; echo PLAIN; cat";
        for (program, ready, history) in [(full, "FULL-SCREEN", false), (plain, "PLAIN", true)] {
            let args = [
                "new-window",
                "-dP",
                "-F",
                "#{pane_id}",
                "-t",
                "probe",
                program,
            ];
            let pane = tmux(&host, binary, &args, None).await.unwrap();
            let mut screen = String::new();
            for _ in 0..80 {
                screen = capture(&host, binary, pane.trim(), true).await.unwrap();
                if screen.contains(ready) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            assert!(screen.contains(ready), "{screen}");
            assert_eq!(screen.contains("\n12\n"), history, "{screen}");
            let look = look(&host, binary, pane.trim()).await.unwrap();
            let plain = capture(&host, binary, pane.trim(), false).await.unwrap();
            assert_eq!(look.text, plain);
            let seen = view(&host, binary, pane.trim()).await.unwrap();
            assert_eq!(
                (&look.view.rows, look.view.cursor),
                (&seen.rows, seen.cursor)
            );
            assert!(seen.rows.iter().any(|row| row.starts_with(ready)));
        }
        let injected = capture(&host, binary, "%0 ; kill-server", true).await;
        assert_eq!(injected.unwrap_err().code, "stale");
        // A program in raw mode can distinguish typed bytes, a bracketed paste and Ctrl+C.
        let record = server.root.join("input-bytes");
        let cmd = format!(
            "stty raw -echo && printf '\\033[?2004h' && cat > {}",
            crate::transport::quote(&record.to_string_lossy())
        );
        let raw_id = tmux(
            &host,
            binary,
            &["new-window", "-dP", "-F", "#{pane_id}", "-t", "probe", &cmd],
            None,
        )
        .await
        .unwrap();
        let raw_id = raw_id.trim();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !record.exists() && std::time::Instant::now() < until {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let typed = "literal ; $(echo BAD) 終";
        let pasted = "a\nb\r\nTab\t.";
        // A person leaves two views open before each step, one on top of the other.
        let open_views = async || {
            let args = ["copy-mode", "-t", raw_id, ";", "clock-mode", "-t", raw_id];
            tmux(&host, binary, &args, None).await.unwrap();
        };
        open_views().await;
        write_text(&host, binary, raw_id, typed, Input::Typed)
            .await
            .unwrap();
        open_views().await;
        write_text(&host, binary, raw_id, pasted, Input::Pasted)
            .await
            .unwrap();
        open_views().await;
        press_key(&host, binary, raw_id, special_key("C-c").unwrap())
            .await
            .unwrap();
        let expected = format!("{typed}\x1b[200~{pasted}\x1b[201~\x03");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while fs::metadata(&record).map_or(0, |m| m.len()) < expected.len() as u64
            && std::time::Instant::now() < until
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read(&record).unwrap(), expected.as_bytes());
        fs::remove_file(record).unwrap();
        let missing = verify_owner(&host, binary, &target("%999999", pid, ""))
            .await
            .unwrap_err();
        assert_eq!(missing.code, "stale");

        // T10: the agent exits and a new program takes the same pane id. The row from the
        // old scan must not read or write it, even if the PID were reused.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        tmux(
            &host,
            binary,
            &["respawn-pane", "-k", "-t", id, "sleep 30"],
            None,
        )
        .await
        .unwrap();
        let panes = list_panes(&host, binary).await.unwrap();
        let new_pid = panes[id].pane_pid;
        let reused = target(id, new_pid, &scanned);
        assert_eq!(
            verify_owner(&host, binary, &reused).await.unwrap_err().code,
            "stale"
        );
    }
}
