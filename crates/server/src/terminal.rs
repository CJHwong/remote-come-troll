//! Terminal actions always resolve their destination on the server.
use crate::{
    config::Config,
    discovery::{Discovery, Lookup, Session},
    error::ApiError,
    images::{self, Attachment},
    transport::Host,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

mod answer;
pub use answer::{Request as AnswerRequest, answer};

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

fn tmux_error(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "tmux", message)
}
fn stale(message: &str) -> ApiError {
    ApiError::new(409, "stale", message)
}
/// Find the session on the named host. Without a host, a shared id is refused, not guessed.
async fn lookup_session(
    discovery: &Discovery,
    id: &str,
    host: Option<&str>,
) -> Result<Session, ApiError> {
    match discovery.lookup(id, host, false).await {
        Lookup::Found(session) => Ok(*session),
        Lookup::Ambiguous => Err(ApiError::new(
            409,
            "host",
            "Two machines have this session. Open it from the session list again.",
        )),
        Lookup::Missing => Err(stale("this session is no longer live")),
    }
}
/// A write may have reached the pane: a paste or an Enter failed in a way that does
/// not prove tmux did nothing. Never retry this automatically.
fn unconfirmed(source: &str) -> ApiError {
    let mut error = ApiError::new(
        502,
        "unconfirmed",
        "Delivery is uncertain. The text may be in the terminal draft or already sent. Check the terminal before you send again.",
    );
    error.detail = source.into();
    error
}
/// The text is in the terminal draft, and the Enter was never pressed, because the
/// check before it failed. The reason tells the user what to review.
fn draft_only(source: ApiError) -> ApiError {
    let mut error = ApiError::new(
        502,
        "draft_only",
        format!(
            "The text is in the terminal draft but was not submitted: {} Review the terminal.",
            source.message
        ),
    );
    error.detail = source.code;
    error
}
/// Cached discovery may be shown, but it cannot authorize a live terminal
/// operation. The host must have answered the latest probe.
fn live(session: &Session) -> Result<(), ApiError> {
    if session.connection == "offline" {
        return Err(ApiError::new(
            409,
            "offline",
            "This session's host is offline. Live terminal actions are disabled.",
        ));
    }
    Ok(())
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
            &["ps", "-ax", "-o", "pid=,ppid=,stat=,lstart=,etime=,comm="],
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

fn checked_owner(
    pane: &str,
    session: &Session,
    panes: &HashMap<String, Pane>,
    procs: &HashMap<i32, Proc>,
) -> Result<(), ApiError> {
    let (agent_pid, started_at) = (session.agent_pid, session.started_at);
    let pane = panes
        .get(pane)
        .ok_or_else(|| stale("the tmux pane is gone"))?;
    let Some(agent) = procs.get(&agent_pid) else {
        return Err(stale("the pane no longer holds this agent"));
    };
    if agent.stat.starts_with('Z') || !is_descendant(procs, agent_pid, pane.pane_pid) {
        return Err(stale("the pane no longer holds this agent"));
    }
    // The process start time from the discovery scan names one process. A recycled
    // PID or a new agent in a reused pane has a different start time.
    if !session.process_started.is_empty() {
        if agent.started != session.process_started {
            return Err(stale(
                "the agent process is not the one this session started",
            ));
        }
        return Ok(());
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
            return Err(stale(
                "the agent process is not the one this session started",
            ));
        }
    }
    Ok(())
}

async fn verify_owner(host: &Host, binary: &str, session: &Session) -> Result<(), ApiError> {
    let (panes, procs) =
        tokio::try_join!(list_panes(host, binary), process_table(host)).map_err(tmux_error)?;
    checked_owner(&session.pane_id, session, &panes, &procs)
}

fn destination<'a>(config: &'a Config, session: &Session) -> Result<(Host, &'a str), ApiError> {
    if session.host.is_empty() || session.host == "Local" {
        return Ok((Host::local(), "tmux"));
    }
    let remote = config
        .remote
        .iter()
        .find(|r| r.name == session.host)
        .ok_or_else(|| ApiError::new(409, "host", "this remote host is not configured"))?;
    Ok((Host::remote(&remote.name, &remote.ssh), &remote.tmux_bin))
}

async fn capture(host: &Host, binary: &str, pane: &str, ansi: bool) -> Result<String, ApiError> {
    // The name becomes part of a tmux command below, so it must be nothing but a pane ID.
    let digits = pane.strip_prefix('%').unwrap_or_default();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(stale("the tmux pane has no valid ID"));
    }
    // A full-screen program draws on the alternate screen, which has no history. tmux
    // would put the older shell output above it, so ask for history only without one.
    // tmux decides within one call, so the program cannot change screens in between.
    let screen = format!("capture-pane -p {} -t {pane}", if ansi { "-e" } else { "" });
    let history = format!("{screen} -S {}", if ansi { "-40" } else { "-35" });
    let args = [
        "if-shell",
        "-F",
        "-t",
        pane,
        "#{alternate_on}",
        &screen,
        &history,
    ];
    tmux(host, binary, &args, None).await.map_err(tmux_error)
}

fn stripped(screen: &str) -> String {
    let mut chars = screen.chars().peekable();
    let mut plain = String::with_capacity(screen.len());
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.next_if_eq(&'[').is_some() {
            for param in chars.by_ref() {
                if ('@'..='~').contains(&param) {
                    break;
                }
            }
        } else {
            plain.push(ch);
        }
    }
    plain
}

fn prompt<'a>(config: &'a Config, screen: &str) -> Option<&'a str> {
    if !config.safety.refuse_on_prompt {
        return None;
    }
    let plain = stripped(screen).to_lowercase();
    config
        .safety
        .prompt_markers
        .iter()
        .find(|marker| !marker.is_empty() && plain.contains(&marker.to_lowercase()))
        .map(String::as_str)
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

#[derive(Clone, Copy, PartialEq)]
enum InputMode {
    Typed,
    Pasted,
    /// A finished message: paste it, then press Enter.
    Message,
    /// A message paste without Enter, so the target can be checked once more
    /// before the Enter answers whatever is on screen.
    MessageDraft,
}
impl InputMode {
    fn message(self) -> bool {
        matches!(self, InputMode::Message | InputMode::MessageDraft)
    }
}

async fn write_text(
    host: &Host,
    binary: &str,
    pane: &str,
    text: &str,
    mode: InputMode,
) -> Result<(), ApiError> {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let buffer = format!(
        "rct-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    tmux(
        host,
        binary,
        &["load-buffer", "-b", &buffer, "-"],
        Some(text.as_bytes()),
    )
    .await
    .map_err(tmux_error)?;
    // Keep input off the shell command line. In typed mode tmux sends raw literal bytes.
    let mut args = vec!["paste-buffer"];
    if mode != InputMode::Typed {
        args.push("-p");
    }
    if !mode.message() {
        args.push("-r");
    }
    args.extend(["-d", "-b", &buffer, "-t", pane]);
    let sent = tmux_attempt(host, binary, &args, None).await;
    if let Err(first) = sent {
        // Compatibility for chat on older tmux. Never retry an ambiguous transport failure.
        let unsupported = first.refused
            && (first.message.contains("unknown flag")
                || first.message.contains("unknown option")
                || first.message.contains("usage:"));
        let result = if mode.message() && !text.contains('\n') && unsupported {
            tmux_attempt(
                host,
                binary,
                &["paste-buffer", "-d", "-b", &buffer, "-t", pane],
                None,
            )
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
                unconfirmed(&failure.message)
            });
        }
    }
    if mode == InputMode::Message {
        press_enter(host, binary, pane).await?;
    }
    Ok(())
}

/// Press Enter after a paste. The text is already in the draft, so any failure here
/// leaves the outcome uncertain.
async fn press_enter(host: &Host, binary: &str, pane: &str) -> Result<(), ApiError> {
    tmux(host, binary, &["send-keys", "-t", pane, "Enter"], None)
        .await
        .map_err(|message| unconfirmed(&message))?;
    Ok(())
}

fn is_slash_command(text: &str) -> bool {
    static SLASH_COMMAND: OnceLock<regex::Regex> = OnceLock::new();
    SLASH_COMMAND
        .get_or_init(|| regex::Regex::new(r"^/[\w-]+(?:\s|$)").expect("constant regex"))
        .is_match(text.trim_start())
}

/// `/rename` with a name on one line. It keeps the thread, unlike a command such as `/new`,
/// and with a name it opens no dialog, so the message path may send it to Codex.
fn is_rename(text: &str) -> bool {
    text.strip_prefix("/rename ")
        .is_some_and(|name| !name.trim().is_empty() && !name.contains(['\n', '\r']))
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

async fn validate_send(
    config: &Config,
    discovery: &Discovery,
    session: &Session,
    text: &str,
) -> Result<(), ApiError> {
    if session.runtime == "codex" {
        if text.contains('\0') {
            return Err(ApiError::new(
                400,
                "invalid_text",
                "Codex messages cannot contain a null character.",
            ));
        }
        if is_slash_command(text) && !is_rename(text) {
            return Err(ApiError::new(
                409,
                "terminal_command",
                "Run slash commands in the Codex terminal, except /rename with a name.",
            ));
        }
        if !is_uuid(&session.session_id) || !discovery.confirms_codex_thread(session).await {
            return Err(ApiError::new(
                409,
                "thread_unknown",
                "Cannot verify which Codex thread owns this pane.",
            ));
        }
    }
    if !config.safety.refuse_on_prompt {
        return Ok(());
    }
    if session.runtime == "codex" && session.needs_input {
        return Err(ApiError::new(
            409,
            "permission_prompt",
            "Codex needs input. Review the terminal before sending.",
        ));
    }
    if session.runtime == "claude" {
        let reason = discovery.claude_waiting_for(session).await.map_err(|_| {
            ApiError::new(
                409,
                "status_unavailable",
                "Could not verify the current Claude session status.",
            )
        })?;
        if [
            "dialog open",
            "permission prompt",
            "sandbox request",
            "worker request",
        ]
        .contains(&reason.as_str())
        {
            let mut err = ApiError::new(
                409,
                "permission_prompt",
                "Claude has an open dialog. Review the terminal before sending.",
            );
            err.detail = reason;
            return Err(err);
        }
    }
    Ok(())
}

pub enum MessagePart {
    Image(Attachment),
    Paste(String),
}

// Count UTF-8 bytes across the whole draft. Each paste will be replayed as
// terminal input, so apply the same control-character rules as a manual paste.
fn check_parts(parts: &[MessagePart], text: &str, limit: usize) -> Result<(), ApiError> {
    if !parts.is_empty() && !text.is_empty() && !valid_input(text, InputMode::Pasted) {
        return Err(ApiError::new(
            400,
            "paste",
            "The caption contains unsupported control characters.",
        ));
    }
    let mut size = text.len();
    for part in parts {
        if let MessagePart::Paste(paste) = part {
            if paste.trim().is_empty() || !valid_input(paste, InputMode::Pasted) {
                return Err(ApiError::new(
                    400,
                    "paste",
                    "Pasted text is empty or contains unsupported control characters.",
                ));
            }
            size += paste.len();
        }
    }
    if size > limit {
        return Err(ApiError::new(
            413,
            "too_large",
            format!(
                "Message and pasted text total {size} bytes. Shorten them to {limit} bytes or less."
            ),
        ));
    }
    Ok(())
}

/// One send gets this long on the server. It ends before the browser's 30 second
/// limit, so the server, not a browser abort, decides what the user is told.
const SEND_BUDGET: std::time::Duration = std::time::Duration::from_secs(25);
/// The same for terminal keystrokes, against the browser's 15 second limit.
const INPUT_BUDGET: std::time::Duration = std::time::Duration::from_secs(12);

/// Deliver one composer message, at most once per `request` id within the memory of
/// recent requests. A repeat of a finished id returns its first outcome without a
/// second paste. A repeat while the first is running gets `in_progress`.
#[allow(clippy::too_many_arguments)]
pub async fn send(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    text: &str,
    expected_host: Option<&str>,
    expected_pane_id: Option<&str>,
    parts: Vec<MessagePart>,
    request: Option<&str>,
) -> Result<Value, ApiError> {
    let request = request.filter(|request| !request.is_empty());
    if request.is_some_and(|request| request.len() > requests::MAX_ID) {
        return Err(ApiError::new(400, "request", "The request id is too long."));
    }
    let key =
        request.map(|request| format!("{}/{id}/{request}", expected_host.unwrap_or_default()));
    if let Some(key) = &key
        && let Some(earlier) = requests::begin(key)
    {
        return earlier;
    }
    // A client that disconnects drops this future mid-send. The guard then records the
    // send as uncertain, so a repeat never pastes twice and never waits ten minutes.
    let _pending = key.as_deref().map(requests::Pending);
    let written = std::sync::atomic::AtomicBool::new(false);
    let delivery = deliver(
        config,
        discovery,
        id,
        text,
        expected_host,
        expected_pane_id,
        parts,
        &written,
    );
    let result = match tokio::time::timeout(SEND_BUDGET, delivery).await {
        Ok(result) => result,
        Err(_) if written.load(Ordering::Relaxed) => {
            Err(unconfirmed("the terminal did not answer in time"))
        }
        Err(_) => Err(ApiError::new(
            504,
            "timeout",
            "Not sent. The terminal did not answer in time.",
        )),
    };
    if let Some(key) = &key {
        requests::finish(key, &result);
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn deliver(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    text: &str,
    expected_host: Option<&str>,
    expected_pane_id: Option<&str>,
    parts: Vec<MessagePart>,
    written: &std::sync::atomic::AtomicBool,
) -> Result<Value, ApiError> {
    if text.trim().is_empty() && parts.is_empty() {
        return Err(ApiError::new(400, "empty", "the message is empty"));
    }
    // Ordinary agent text must not carry terminal escapes. Newlines, carriage
    // returns and tabs stay because messages and code blocks use them.
    if parts.is_empty() && !valid_input(text, InputMode::Pasted) {
        return Err(ApiError::new(
            400,
            "message",
            "The message contains an unsupported control character.",
        ));
    }
    check_parts(&parts, text, config.safety.max_message_bytes)?;
    let session = lookup_session(discovery, id, expected_host).await?;
    live(&session)?;
    if expected_host.is_some_and(|host| host != session.host) {
        return Err(stale("The selected session moved to another host."));
    }
    let pane = &session.pane_id;
    if expected_pane_id.is_some_and(|expected| expected != pane) {
        return Err(stale("The selected session moved to another pane."));
    }
    if session.runtime == "codex"
        && parts
            .iter()
            .any(|part| matches!(part, MessagePart::Paste(s) if is_slash_command(s)))
    {
        return Err(ApiError::new(
            409,
            "terminal_command",
            "Run slash commands in the Codex terminal.",
        ));
    }
    let (host, binary) = destination(config, &session)?;
    let _guard = lock_pane(&session.host, pane).await;
    check_message(config, discovery, &session, &host, binary, text).await?;
    if parts.is_empty() {
        // Paste first, then check once more before Enter. The second check
        // catches a dialog that opened while the paste crossed the transport.
        written.store(true, Ordering::Relaxed);
        write_text(&host, binary, pane, text, InputMode::MessageDraft).await?;
        if let Err(error) = check_message(config, discovery, &session, &host, binary, text).await {
            return Err(draft_only(error));
        }
        press_enter(&host, binary, pane).await?;
    } else {
        let mut pastes = Vec::with_capacity(parts.len());
        let mut uploaded = false;
        for part in parts {
            pastes.push(match part {
                MessagePart::Paste(s) => s,
                MessagePart::Image(image) => {
                    uploaded = true;
                    stage_image(config, &session, &host, image).await?
                }
            });
        }
        // Uploading can take several seconds. Check the same agent, pane,
        // thread and prompt again while holding the per-pane send lock.
        if uploaded {
            check_message(config, discovery, &session, &host, binary, text).await?;
        }
        written.store(true, Ordering::Relaxed);
        paste_message(
            config, discovery, &session, &host, binary, pane, &pastes, text,
        )
        .await?;
    }
    Ok(json!({"ok":true}))
}

async fn check_message(
    config: &Config,
    discovery: &Discovery,
    session: &Session,
    host: &Host,
    binary: &str,
    text: &str,
) -> Result<(), ApiError> {
    let pane = &session.pane_id;
    validate_send(config, discovery, session, text).await?;
    if !config.safety.refuse_on_prompt {
        return verify_owner(host, binary, session).await;
    }
    // Both are reads, so run them together and save a round trip on a remote host. The
    // screen counts only when the owner check passes.
    let (owner, screen) = tokio::join!(
        verify_owner(host, binary, session),
        capture(host, binary, pane, false)
    );
    owner?;
    if let Some(marker) = prompt(config, &screen?) {
        let mut err = ApiError::new(
            409,
            "permission_prompt",
            "a prompt is open in the terminal; review it before sending",
        );
        err.detail = marker.into();
        return Err(err);
    }
    Ok(())
}

async fn stage_image(
    config: &Config,
    session: &Session,
    host: &Host,
    image: Attachment,
) -> Result<String, ApiError> {
    let err = || {
        ApiError::new(
            502,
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

#[allow(clippy::too_many_arguments)]
async fn paste_message(
    config: &Config,
    discovery: &Discovery,
    session: &Session,
    host: &Host,
    binary: &str,
    pane: &str,
    pastes: &[String],
    text: &str,
) -> Result<(), ApiError> {
    // Agents recognize an image when its path arrives as its own bracketed
    // paste. Only the explicit web Send action finishes the draft with Enter.
    let texts = pastes
        .iter()
        .map(String::as_str)
        .chain((!text.trim().is_empty()).then_some(text));
    for (index, paste) in texts.enumerate() {
        // After the first paste, any failure leaves part of the message in the draft.
        match write_text(host, binary, pane, paste, InputMode::Pasted).await {
            Ok(()) => {}
            Err(error) if index == 0 => return Err(error),
            Err(error) => return Err(unconfirmed(&error.message)),
        }
    }
    // The pastes can take seconds. Check the agent, pane, thread and prompt
    // once more before the Enter that would answer a dialog.
    if let Err(error) = check_message(config, discovery, session, host, binary, text).await {
        return Err(draft_only(error));
    }
    press_enter(host, binary, pane).await?;
    Ok(())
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

struct TerminalTarget<'a> {
    host: Host,
    binary: &'a str,
    pane: String,
    _guard: OwnedMutexGuard<()>,
}
async fn resolve_terminal<'a>(
    config: &'a Config,
    discovery: &Discovery,
    id: &str,
    expected: Option<(&str, &str)>,
) -> Result<TerminalTarget<'a>, ApiError> {
    let session = lookup_session(discovery, id, expected.map(|(host, _)| host)).await?;
    live(&session)?;
    if expected.is_some_and(|(host, pane)| host != session.host || pane != session.pane_id) {
        return Err(stale("The selected terminal changed. Reopen Terminal."));
    }
    let guard = lock_pane(&session.host, &session.pane_id).await;
    let (host, binary) = destination(config, &session)?;
    verify_owner(&host, binary, &session).await?;
    Ok(TerminalTarget {
        host,
        binary,
        pane: session.pane_id,
        _guard: guard,
    })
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
    let dest = resolve_terminal(config, discovery, id, target).await?;
    // A key without a terminal target exists only to answer an open prompt, so it
    // needs a visible prompt whatever the safety setting says.
    if target.is_none()
        && prompt(
            config,
            &capture(&dest.host, dest.binary, &dest.pane, false).await?,
        )
        .is_none()
    {
        return Err(ApiError::new(409, "no_prompt", "no prompt is open"));
    }
    tmux(
        &dest.host,
        dest.binary,
        &["send-keys", "-t", &dest.pane, key],
        None,
    )
    .await
    .map_err(tmux_error)?;
    Ok(json!({"ok":true}))
}

fn valid_input(text: &str, mode: InputMode) -> bool {
    !text.is_empty()
        && !text.chars().any(|c| {
            c.is_control() && !(mode == InputMode::Pasted && matches!(c, '\n' | '\r' | '\t'))
        })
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
        "text" => InputMode::Typed,
        "paste" => InputMode::Pasted,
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
    let delivery = async {
        let dest = resolve_terminal(config, discovery, id, Some(target)).await?;
        written.store(true, Ordering::Relaxed);
        write_text(&dest.host, dest.binary, &dest.pane, text, mode).await
    };
    match tokio::time::timeout(INPUT_BUDGET, delivery).await {
        Ok(result) => result?,
        Err(_) if written.load(Ordering::Relaxed) => {
            return Err(unconfirmed("the terminal did not answer in time"));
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

/// Read the pane after the same ownership check a write uses, so a stale row never
/// shows another process's screen.
pub async fn screen(
    config: &Config,
    discovery: &Discovery,
    id: &str,
    expected_host: Option<&str>,
    expected_pane_id: Option<&str>,
) -> Result<Value, ApiError> {
    let session = lookup_session(discovery, id, expected_host).await?;
    live(&session)?;
    if expected_host.is_some_and(|host| !host.is_empty() && host != session.host) {
        return Err(stale("The selected session moved to another host."));
    }
    if expected_pane_id.is_some_and(|pane| !pane.is_empty() && pane != session.pane_id) {
        return Err(stale("The selected session moved to another pane."));
    }
    let (host, binary) = destination(config, &session)?;
    verify_owner(&host, binary, &session).await?;
    let text = capture(&host, binary, &session.pane_id, true).await?;
    let marker = prompt(config, &text).unwrap_or_default();
    Ok(
        json!({"text":text,"prompt":marker,"paneId":session.pane_id,"id":session.session_id,"host":session.host}),
    )
}

/// A bounded memory of recent send requests. It stops a double click or a replayed
/// request from pasting twice. tmux cannot give exactly-once delivery, and this does
/// not claim it: a request without an id, or one older than the memory, runs again.
mod requests {
    use crate::error::ApiError;
    use serde_json::Value;
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::{Duration, Instant},
    };

    const CAPACITY: usize = 256;
    pub(super) const MAX_ID: usize = 128;

    /// Ends a running entry as uncertain if its send never finished.
    pub(super) struct Pending<'a>(pub(super) &'a str);

    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            let mut table = table().lock().unwrap_or_else(|p| p.into_inner());
            if let Some((at, outcome @ Outcome::Running)) = table.get_mut(self.0) {
                let error = super::unconfirmed("the request ended before the send finished");
                *at = Instant::now();
                *outcome =
                    Outcome::Done(Err((error.status, error.code, error.message, error.detail)));
            }
        }
    }
    const MEMORY: Duration = Duration::from_secs(600);

    enum Outcome {
        Running,
        Done(Result<Value, (u16, String, String, String)>),
    }

    fn table() -> &'static Mutex<HashMap<String, (Instant, Outcome)>> {
        static TABLE: OnceLock<Mutex<HashMap<String, (Instant, Outcome)>>> = OnceLock::new();
        TABLE.get_or_init(Mutex::default)
    }

    /// Record `key` as running, or return what an earlier request with it got.
    pub(super) fn begin(key: &str) -> Option<Result<Value, ApiError>> {
        let mut table = table().lock().unwrap_or_else(|p| p.into_inner());
        table.retain(|_, (at, _)| at.elapsed() < MEMORY);
        if let Some((_, outcome)) = table.get(key) {
            return Some(match outcome {
                Outcome::Running => Err(ApiError::new(
                    409,
                    "in_progress",
                    "This message is still being sent. Wait for the result.",
                )),
                Outcome::Done(Ok(value)) => Ok(value.clone()),
                Outcome::Done(Err((status, code, message, detail))) => {
                    let mut error = ApiError::new(*status, code, message.clone());
                    error.detail.clone_from(detail);
                    Err(error)
                }
            });
        }
        if table.len() >= CAPACITY {
            // Only a finished entry may go. Forgetting a running one would let a repeat
            // paste the same text twice.
            let oldest = table
                .iter()
                .filter(|(_, (_, outcome))| matches!(outcome, Outcome::Done(_)))
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone());
            let Some(oldest) = oldest else {
                return Some(Err(ApiError::new(
                    503,
                    "busy",
                    "Not sent. Too many messages are being sent. Try again shortly.",
                )));
            };
            table.remove(&oldest);
        }
        table.insert(key.to_owned(), (Instant::now(), Outcome::Running));
        None
    }

    pub(super) fn finish(key: &str, result: &Result<Value, ApiError>) {
        let outcome = match result {
            Ok(value) => Ok(value.clone()),
            Err(e) => Err((
                e.status,
                e.code.clone(),
                e.message.clone(),
                e.detail.clone(),
            )),
        };
        let mut table = table().lock().unwrap_or_else(|p| p.into_inner());
        table.insert(key.to_owned(), (Instant::now(), Outcome::Done(outcome)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pasted_text_shares_the_utf8_budget_with_the_caption() {
        let parts = [
            MessagePart::Paste("台灣".into()),
            MessagePart::Paste("a\n\t".into()),
        ];
        check_parts(&parts, "ok", 11).unwrap();
        assert_eq!(check_parts(&parts, "ok", 10).unwrap_err().status, 413);
    }

    #[test]
    fn paste_blocks_reject_empty_text_and_terminal_control_sequences() {
        for s in ["", "  \t\n", "a\x1b[201~b", "abc\0", "a\u{3}"] {
            let parts = [
                MessagePart::Paste("first".into()),
                MessagePart::Paste(s.into()),
            ];
            assert_eq!(check_parts(&parts, "", 100).unwrap_err().status, 400);
        }
        let parts = [MessagePart::Paste("first".into())];
        assert_eq!(
            check_parts(&parts, "a\x1b[201~", 100).unwrap_err().status,
            400
        );
    }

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
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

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
        let replaced = checked_owner("%1", &row, &panes, &procs("Mon Dec 14 10:00:01 2026"));
        assert_eq!(replaced.unwrap_err().code, "stale");
        // A zombie or a missing pane is stale whatever the time says.
        let mut zombie = procs("Mon Dec 14 10:00:00 2026");
        zombie.get_mut(&200).unwrap().stat = "Z".into();
        assert!(checked_owner("%1", &row, &panes, &zombie).is_err());
        assert!(checked_owner("%2", &row, &panes, &procs("Mon Dec 14 10:00:00 2026")).is_err());
    }

    /// E3/T17: a repeated request id never runs twice. While the first runs, the second
    /// is told to wait. After it finishes, a repeat gets the first outcome.
    #[test]
    fn a_repeated_request_id_returns_the_first_outcome() {
        let key = format!("Local/s1/{}", rand::random::<u64>());
        assert!(requests::begin(&key).is_none());
        assert_eq!(
            requests::begin(&key).unwrap().unwrap_err().code,
            "in_progress"
        );
        requests::finish(&key, &Err(unconfirmed("timeout")));
        let repeat = requests::begin(&key).unwrap().unwrap_err();
        assert_eq!(repeat.code, "unconfirmed");
        // A send dropped mid-flight, such as by a client disconnect, ends as uncertain.
        let dropped = format!("Local/s1/{}", rand::random::<u64>());
        assert!(requests::begin(&dropped).is_none());
        drop(requests::Pending(&dropped));
        assert_eq!(
            requests::begin(&dropped).unwrap().unwrap_err().code,
            "unconfirmed"
        );
        assert_eq!(repeat.detail, "timeout");
        let other = format!("Local/s1/{}", rand::random::<u64>());
        assert!(requests::begin(&other).is_none());
        requests::finish(&other, &Ok(json!({"ok":true})));
        assert_eq!(requests::begin(&other).unwrap().unwrap()["ok"], true);
    }

    /// E3: tmux refusing a paste means nothing reached the pane. A paste that times out
    /// may have reached it, so it is reported as uncertain, never as a plain failure.
    #[tokio::test]
    async fn a_paste_failure_says_whether_text_may_have_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let fake = |name: &str, paste: &str| {
            let path = dir.path().join(name);
            fs::write(
                &path,
                format!("#!/bin/sh\ncase \"$1\" in load-buffer) cat >/dev/null; exit 0;; paste-buffer) {paste};; *) exit 0;; esac\n"),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let refused = fake("refused", "echo \"can't find pane: %9\" >&2; exit 1");
        let error = write_text(&Host::local(), &refused, "%9", "hi", InputMode::Pasted)
            .await
            .unwrap_err();
        assert_eq!(error.code, "tmux");
        let stuck = fake("stuck", "exec sleep 30");
        let error = write_text(&Host::local(), &stuck, "%9", "hi", InputMode::Pasted)
            .await
            .unwrap_err();
        assert_eq!(error.code, "unconfirmed");
    }

    #[test]
    fn slash_commands_are_not_file_paths() {
        assert!(is_slash_command("  /status\n"));
        assert!(is_slash_command("/test-plugin arg"));
        assert!(!is_slash_command("/status.html"));
        assert!(!is_slash_command("/ slash"));
        // Codex may get a rename with a name, and no other command behind it.
        assert!(is_rename("/rename Fix the /new page"));
        for text in [
            "/rename",
            "/rename  ",
            "/renamed x",
            "/new",
            "/rename a\n/new",
            " /rename a",
        ] {
            assert!(!is_rename(text), "{text:?}");
        }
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
        fs::write(
            &server.wrapper,
            format!(
                "#!/bin/sh\nexec tmux -S {} \"$@\"\n",
                crate::transport::quote(&server.root.join("sock").to_string_lossy())
            ),
        )
        .unwrap();
        fs::set_permissions(&server.wrapper, fs::Permissions::from_mode(0o700)).unwrap();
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
        verify_owner(&host, binary, &target(id, pid, &scanned))
            .await
            .unwrap();
        let error = verify_owner(&host, binary, &target(id, std::process::id() as i32, ""))
            .await
            .unwrap_err();
        assert_eq!(error.code, "stale");

        write_text(
            &host,
            binary,
            id,
            "quoted $input; 'check'",
            InputMode::Message,
        )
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
        write_text(&host, binary, raw_id, typed, InputMode::Typed)
            .await
            .unwrap();
        write_text(&host, binary, raw_id, pasted, InputMode::Pasted)
            .await
            .unwrap();
        tmux(
            &host,
            binary,
            &["send-keys", "-t", raw_id, special_key("C-c").unwrap()],
            None,
        )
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
