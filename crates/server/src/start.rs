//! Start a new agent session in a new window of the busiest tmux session, or in a new
//! detached tmux session when no tmux session has an agent. The desktop owner and an
//! enrolled phone may use it, and a folder that needs trust needs an explicit choice.
use crate::{
    auth::Context,
    config::{Config, StarterConfig},
    discovery::{Discovery, Session},
    error::ApiError,
    tmux_job,
    transport::{Host, quote},
    web::{App, to_the_end},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::sleep;

/// A new agent can take a few seconds to write its first hook event.
const WAIT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(750);
const TMUX_TIMEOUT: u64 = 15;
const PANE_WIDTH: &str = "160";
const PANE_HEIGHT: &str = "45";

#[derive(Debug, Deserialize)]
struct Request {
    host: String,
    runtime: String,
    cwd: String,
    #[serde(default)]
    trust: bool,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    starter: String,
}

#[derive(Debug)]
struct Target {
    /// The name that the console and the A2A tasks use for the machine.
    host_name: String,
    host: Host,
    tmux: String,
    runtime: &'static str,
    binary: String,
    /// A shell function loaded by an interactive shell. Empty for a binary.
    function: String,
    shell: String,
    args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreatedKind {
    Session,
    Window,
}

struct Created {
    kind: CreatedKind,
    id: String,
    window_id: String,
    pane_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prompt {
    ClaudeFolder,
    CodexHooks,
}

fn invalid(code: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(400, code, message)
}

fn command_word(binary: &str) -> String {
    if let Some(rest) = binary.strip_prefix("~/") {
        format!("\"$HOME\"/{}", quote(rest))
    } else if binary == "~" {
        "\"$HOME\"".into()
    } else {
        quote(binary)
    }
}

/// The command that tmux runs inside the new pane. The path is the only user-owned
/// word, and `quote` keeps it one word. The optional Codex flag applies only to this
/// invocation; it does not save hook trust in the profile.
fn launch_command(target: &Target, trust: bool, prompt: &str) -> String {
    let mut words = vec![
        "env".to_owned(),
        "PATH=\"$PATH:$HOME/.local/bin:$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin\""
            .into(),
        "LANG=\"${LANG:-en_US.UTF-8}\"".into(),
    ];
    if target.function.is_empty() {
        words.push(command_word(&target.binary));
    } else {
        words.push(command_word(&target.shell));
        words.push("-ic".into());
        words.push(quote(&format!("{} \"$@\"", target.function)));
        words.push(quote("rc-troll-start"));
    }
    for arg in &target.args {
        words.push(quote(arg));
    }
    if target.runtime == rc_troll_agents::CODEX.runtime() && trust {
        words.push("--dangerously-bypass-hook-trust".into());
    }
    if !prompt.is_empty() {
        words.push("--".into());
        words.push(quote(prompt));
    }
    words.join(" ")
}

fn trust_prompt(runtime: &str, screen: &str) -> Option<Prompt> {
    let lower = screen.to_ascii_lowercase();
    match runtime {
        "claude"
            if (screen.contains("Trust this folder?")
                || screen.contains("Do you trust the files in this folder?"))
                && screen.contains("Yes, I trust this folder") =>
        {
            Some(Prompt::ClaudeFolder)
        }
        "codex"
            if lower.contains("hooks need review")
                && (lower.contains("review hooks")
                    || lower.contains("trust all and continue")
                    || lower.contains("hooks are new or changed")) =>
        {
            Some(Prompt::CodexHooks)
        }
        _ => None,
    }
}

fn target(
    config: &Config,
    host_name: &str,
    runtime: &str,
    starter: Option<&StarterConfig>,
) -> Result<Target, ApiError> {
    let agent = rc_troll_agents::find(runtime)
        .expect("caller checked the runtime")
        .runtime();
    let (function, shell, args) = match starter {
        Some(starter) => (
            starter.function.clone(),
            starter.shell.clone(),
            starter.args.clone(),
        ),
        None => (String::new(), String::new(), Vec::new()),
    };
    if host_name == "Local" {
        let binary = match starter {
            Some(starter) if !starter.command.is_empty() => starter.command.clone(),
            _ => match runtime {
                "claude" => config.agents.claude_bin.trim().into(),
                _ => runtime.into(),
            },
        };
        return Ok(Target {
            host_name: "Local".into(),
            host: Host::local(),
            tmux: "tmux".into(),
            runtime: agent,
            binary: if binary.is_empty() {
                runtime.into()
            } else {
                binary
            },
            function,
            shell,
            args,
        });
    }
    let remote = config
        .remote
        .iter()
        .find(|remote| remote.name == host_name)
        .ok_or_else(|| invalid("host", format!("Unknown machine: {host_name}.")))?;
    let binary = match starter {
        Some(starter) if !starter.command.is_empty() => starter.command.clone(),
        _ => match runtime {
            "claude" => remote.claude_bin.trim().into(),
            "codex" => remote.codex_bin.trim().into(),
            _ => "pi".into(),
        },
    };
    Ok(Target {
        host_name: remote.name.clone(),
        host: Host::remote(&remote.name, &remote.ssh),
        tmux: if remote.tmux_bin.trim().is_empty() {
            "tmux".into()
        } else {
            remote.tmux_bin.clone()
        },
        runtime: agent,
        binary: if binary.is_empty() {
            runtime.into()
        } else {
            binary
        },
        function,
        shell,
        args,
    })
}

async fn resolve_cwd(host: &Host, host_name: &str, cwd: &str) -> Result<String, ApiError> {
    if cwd.is_empty() || cwd.contains(['\n', '\r', '\0']) {
        return Err(invalid("cwd", "The folder must be an absolute path."));
    }
    if !cwd.starts_with('/') {
        return Err(invalid("cwd", "The folder must be an absolute path."));
    }
    let script = format!("cd {} && pwd -P", quote(cwd));
    let output = host.raw(&script, None, 10).await.map_err(|error| {
        ApiError::new(
            502,
            "host",
            format!("Could not look at {host_name}. Try again."),
        )
        .with_detail(error)
    })?;
    if !output.status.success() {
        if matches!(host, Host::Remote { .. }) && output.status.code() == Some(255) {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(
                ApiError::new(502, "host", format!("{host_name} did not answer."))
                    .with_detail(detail),
            );
        }
        return Err(invalid(
            "cwd",
            "The folder does not exist or cannot be opened.",
        ));
    }
    let resolved = String::from_utf8_lossy(&output.stdout);
    let resolved = resolved.trim_end_matches('\n');
    if resolved.is_empty() || !resolved.starts_with('/') || resolved.contains(['\n', '\r']) {
        return Err(invalid("cwd", "The folder path is not valid."));
    }
    Ok(resolved.to_owned())
}

async fn tmux_run(
    host: &Host,
    binary: &str,
    args: &[&str],
    seconds: u64,
) -> Result<String, String> {
    let mut command = Vec::with_capacity(args.len() + 1);
    command.push(binary);
    command.extend_from_slice(args);
    let output = host.run(&command, None, seconds).await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let error = error.trim();
    Err(if error.is_empty() {
        format!("tmux {} failed", args.first().copied().unwrap_or("command"))
    } else {
        error.to_owned()
    })
}

fn valid_target(value: &str, prefix: char) -> bool {
    let digits = value.strip_prefix(prefix).unwrap_or_default();
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn parse_created(created: &str, kind: CreatedKind) -> Result<Created, ApiError> {
    let created = created.trim_end_matches(['\n', '\r']);
    let fields: Vec<&str> = created.split('\t').collect();
    let (id, window_id, pane_id) = match (kind, fields.as_slice()) {
        (CreatedKind::Session, [session, window, pane]) => (*session, *window, *pane),
        (CreatedKind::Window, [window, pane]) => (*window, *window, *pane),
        _ => {
            return Err(ApiError::new(
                502,
                "tmux",
                "tmux returned an unexpected session identity.",
            ));
        }
    };
    let prefix = match kind {
        CreatedKind::Session => '$',
        CreatedKind::Window => '@',
    };
    if !valid_target(id, prefix) || !valid_target(window_id, '@') || !valid_target(pane_id, '%') {
        return Err(ApiError::new(
            502,
            "tmux",
            "tmux returned an unexpected session identity.",
        ));
    }
    Ok(Created {
        kind,
        id: id.into(),
        window_id: window_id.into(),
        pane_id: pane_id.into(),
    })
}

/// Start with a placeholder so the server can set `remain-on-exit` before
/// the wrapper runs. A failed start then keeps its output for the error.
const PLACEHOLDER: &str = "sleep 30";

async fn prepare_pane(
    target: &Target,
    created: &Created,
    cwd: &str,
    command: &str,
) -> Result<(), ApiError> {
    let kept = tmux_run(
        &target.host,
        &target.tmux,
        &[
            "set-option",
            "-w",
            "-t",
            &created.window_id,
            "remain-on-exit",
            "on",
        ],
        TMUX_TIMEOUT,
    )
    .await;
    if let Err(error) = kept {
        return Err(ApiError::new(
            502,
            "tmux",
            format!("Could not prepare the tmux pane: {error}"),
        ));
    }
    tmux_run(
        &target.host,
        &target.tmux,
        &[
            "respawn-pane",
            "-k",
            "-t",
            &created.pane_id,
            "-c",
            cwd,
            command,
        ],
        TMUX_TIMEOUT,
    )
    .await
    .map(|_| ())
    .map_err(|error| ApiError::new(502, "tmux", format!("Could not start the agent: {error}")))
}

async fn create_session(
    target: &Target,
    session_name: &str,
    cwd: &str,
    command: &str,
) -> Result<Created, ApiError> {
    let format = "#{session_id}\t#{window_id}\t#{pane_id}";
    let args = [
        "new-session",
        "-d",
        "-P",
        "-F",
        format,
        "-s",
        session_name,
        "-n",
        target.runtime,
        "-c",
        cwd,
        "-x",
        PANE_WIDTH,
        "-y",
        PANE_HEIGHT,
        PLACEHOLDER,
    ];
    let created = if tmux_job::applies(&target.host, &target.tmux).await {
        tmux_job::run(&target.tmux, &args, TMUX_TIMEOUT).await
    } else {
        tmux_run(&target.host, &target.tmux, &args, TMUX_TIMEOUT).await
    };
    let created = created
        .map_err(|error| ApiError::new(502, "tmux", format!("Could not start tmux: {error}")))?;
    let created = parse_created(&created, CreatedKind::Session)?;
    if let Err(error) = prepare_pane(target, &created, cwd, command).await {
        kill(target, &created).await;
        return Err(error);
    }
    Ok(created)
}

async fn create_window(
    target: &Target,
    session_name: &str,
    cwd: &str,
    command: &str,
) -> Result<Created, ApiError> {
    let format = "#{window_id}\t#{pane_id}";
    let destination = format!("{session_name}:");
    let args = [
        "new-window",
        "-d",
        "-P",
        "-F",
        format,
        "-t",
        &destination,
        "-n",
        target.runtime,
        "-c",
        cwd,
        PLACEHOLDER,
    ];
    let created = tmux_run(&target.host, &target.tmux, &args, TMUX_TIMEOUT)
        .await
        .map_err(|error| ApiError::new(502, "tmux", format!("Could not start tmux: {error}")))?;
    let created = parse_created(&created, CreatedKind::Window)?;
    if let Err(error) = prepare_pane(target, &created, cwd, command).await {
        kill(target, &created).await;
        return Err(error);
    }
    Ok(created)
}

/// The session with the most agent panes. A tie goes to the session with more
/// panes, then to the first name in order. A pane that is not in tmux is ignored.
fn busiest_session(pane_ids: &[String], panes: &str) -> Option<String> {
    let by_pane: HashMap<&str, &str> = panes
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for session in by_pane.values() {
        counts.entry(session).or_default().1 += 1;
    }
    for pane_id in pane_ids {
        if let Some(session) = by_pane.get(pane_id.as_str()) {
            counts.entry(session).or_default().0 += 1;
        }
    }
    let mut ranked: Vec<_> = counts
        .into_iter()
        .filter(|(_, (agents, _))| *agents > 0)
        .collect();
    ranked.sort_by(
        |(a_name, (a_agents, a_panes)), (b_name, (b_agents, b_panes))| {
            b_agents
                .cmp(a_agents)
                .then_with(|| b_panes.cmp(a_panes))
                .then_with(|| a_name.cmp(b_name))
        },
    );
    ranked.into_iter().next().map(|(name, _)| name.to_owned())
}

async fn busiest_tmux_session(discovery: &Discovery, target: &Target) -> Option<String> {
    let rows = discovery.host_view(&target.host_name).await;
    let pane_ids: Vec<String> = rows
        .into_iter()
        .filter(|row| row.host == target.host_name)
        .map(|row| row.pane_id)
        .collect();
    if pane_ids.is_empty() {
        return None;
    }
    let panes = tmux_run(
        &target.host,
        &target.tmux,
        &["list-panes", "-a", "-F", "#{pane_id}\t#{session_name}"],
        TMUX_TIMEOUT,
    )
    .await
    .ok()?;
    busiest_session(&pane_ids, &panes)
}

async fn session_gone(target: &Target, session_name: &str) -> bool {
    tmux_run(
        &target.host,
        &target.tmux,
        &["has-session", "-t", session_name],
        TMUX_TIMEOUT,
    )
    .await
    .is_err()
}

async fn pane_dead(target: &Target, created: &Created) -> bool {
    match tmux_run(
        &target.host,
        &target.tmux,
        &[
            "display-message",
            "-p",
            "-t",
            &created.pane_id,
            "#{pane_dead}",
        ],
        TMUX_TIMEOUT,
    )
    .await
    {
        Ok(dead) => dead.trim() != "0",
        Err(_) => true,
    }
}

/// The last lines of the pane. The placeholder and failed wrappers stay in
/// the pane because `prepare_pane` sets `remain-on-exit`.
fn output_excerpt(screen: &str) -> String {
    let lines: Vec<&str> = screen
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Pane is dead ("))
        .collect();
    let tail = &lines[lines.len().saturating_sub(12)..];
    let mut text = tail.join("\n");
    let length = text.chars().count();
    if length > 2000 {
        text = text.chars().skip(length - 2000).collect();
    }
    text
}

async fn pane_output(target: &Target, created: &Created) -> String {
    let screen = tmux_run(
        &target.host,
        &target.tmux,
        &[
            "capture-pane",
            "-p",
            "-J",
            "-S",
            "-100",
            "-t",
            &created.pane_id,
        ],
        TMUX_TIMEOUT,
    )
    .await
    .unwrap_or_default();
    output_excerpt(&screen)
}

async fn release_remain(target: &Target, created: &Created) {
    let _ = tmux_run(
        &target.host,
        &target.tmux,
        &[
            "set-option",
            "-w",
            "-t",
            &created.window_id,
            "remain-on-exit",
            "off",
        ],
        TMUX_TIMEOUT,
    )
    .await;
}

async fn start_failed(target: &Target, created: &Created) -> ApiError {
    let error = ApiError::new(
        502,
        "agent_start",
        format!(
            "The {} agent exited before it started a session. Check that it is installed, its credentials are valid and its plugin is enabled.",
            target.runtime
        ),
    );
    let output = pane_output(target, created).await;
    if output.is_empty() {
        error
    } else {
        error.with_detail(output)
    }
}

async fn kill(target: &Target, created: &Created) {
    let command = match created.kind {
        CreatedKind::Session => "kill-session",
        CreatedKind::Window => "kill-window",
    };
    let _ = tmux_run(
        &target.host,
        &target.tmux,
        &[command, "-t", &created.id],
        10,
    )
    .await;
}

fn needs_trust(runtime: &str) -> ApiError {
    let message = match runtime {
        "claude" => "Claude Code does not trust this folder yet. Choose Trust and start.",
        "codex" => "Codex has hooks that need review. Choose Trust and start.",
        _ => "This agent needs trust before it can start. Choose Trust and start.",
    };
    ApiError::new(409, "needs_trust", message)
}

async fn wait(
    discovery: &Discovery,
    target: &Target,
    created: &Created,
    trust: bool,
) -> Result<Session, ApiError> {
    let deadline = Instant::now() + WAIT;
    let mut accepted_at: Option<Instant> = None;
    loop {
        match discovery
            .pane_now(&target.host_name, &created.pane_id)
            .await
        {
            Ok(Some(row)) if row.runtime == target.runtime => {
                release_remain(target, created).await;
                return Ok(row);
            }
            Ok(Some(_)) | Ok(None) => {}
            Err(error) => {
                return Err(ApiError::new(
                    502,
                    "host",
                    format!("Could not read sessions on {}.", target.host_name),
                )
                .with_detail(error));
            }
        }
        if pane_dead(target, created).await {
            return Err(start_failed(target, created).await);
        }
        let screen = tmux_run(
            &target.host,
            &target.tmux,
            &["capture-pane", "-p", "-t", &created.pane_id],
            TMUX_TIMEOUT,
        )
        .await
        .unwrap_or_default();
        if let Some(prompt) = trust_prompt(target.runtime, &screen) {
            if !trust {
                return Err(needs_trust(target.runtime));
            }
            match prompt {
                Prompt::ClaudeFolder if accepted_at.is_none() => {
                    accepted_at = Some(Instant::now());
                    tmux_run(
                        &target.host,
                        &target.tmux,
                        &["send-keys", "-t", &created.pane_id, "Down", "Enter"],
                        TMUX_TIMEOUT,
                    )
                    .await
                    .map_err(|error| {
                        ApiError::new(502, "tmux", format!("Could not accept the prompt: {error}"))
                    })?;
                }
                Prompt::ClaudeFolder
                    if accepted_at.is_some_and(|at| at.elapsed() > Duration::from_secs(8)) =>
                {
                    return Err(ApiError::new(
                        409,
                        "trust_failed",
                        "Claude Code still waits for the folder trust prompt. Open the agent once in this folder.",
                    ));
                }
                Prompt::CodexHooks => {
                    return Err(ApiError::new(
                        409,
                        "trust_failed",
                        "Codex still asks for hook review. Update Codex or review its hooks in /hooks.",
                    ));
                }
                Prompt::ClaudeFolder => {}
            }
        }
        if Instant::now() >= deadline {
            let error = ApiError::new(
                504,
                "timeout",
                "The session did not appear in time. Check the agent, its credentials and its hooks.",
            );
            let output = pane_output(target, created).await;
            return Err(if output.is_empty() {
                error
            } else {
                error.with_detail(output)
            });
        }
        sleep(POLL).await;
    }
}

async fn run(app: &Arc<App>, context: Context, body: &[u8]) -> Result<Value, ApiError> {
    // The auth guard admits the desktop owner and enrolled phones on this route.
    let request: Request = serde_json::from_slice(body).map_err(|_| {
        invalid(
            "invalid_request",
            "The request body must name the host, agent and folder.",
        )
    })?;
    let runtime_state = app.runtime.borrow().clone();
    let starter_name = request.starter.trim();
    let starter = if starter_name.is_empty() {
        None
    } else {
        Some(
            runtime_state
                .config
                .starter
                .iter()
                .find(|starter| starter.name == starter_name)
                .ok_or_else(|| invalid("starter", format!("Unknown starter: {starter_name}.")))?,
        )
    };
    let runtime = starter
        .map(|starter| starter.runtime.as_str())
        .unwrap_or_else(|| request.runtime.trim());
    let Some(agent) = rc_troll_agents::find(runtime) else {
        return Err(invalid(
            "runtime",
            "The agent must be claude, codex or pi, or a configured starter.",
        ));
    };
    let runtime = agent.runtime();
    let host_name = request.host.trim();
    if host_name.is_empty() {
        return Err(invalid(
            "host",
            "The machine must be Local or a configured remote.",
        ));
    }
    if let Some(starter) = starter
        && !starter.available_on(host_name)
    {
        return Err(invalid(
            "starter",
            format!(
                "The starter \"{}\" is not available on {host_name}.",
                starter.name
            ),
        ));
    }
    let prompt = request.prompt.trim();
    if prompt.contains('\0') {
        return Err(invalid(
            "prompt",
            "The first message contains an unsupported character.",
        ));
    }
    if prompt.len() > runtime_state.config.safety.max_message_bytes {
        return Err(ApiError::new(
            413,
            "prompt",
            "The first message is too large.",
        ));
    }
    let target = target(&runtime_state.config, host_name, runtime, starter)?;
    let cwd = resolve_cwd(&target.host, &target.host_name, request.cwd.trim()).await?;
    let trust = request.trust;
    if runtime == rc_troll_agents::CODEX.runtime() && prompt.is_empty() {
        return Err(invalid(
            "prompt",
            "Codex needs a first message to create a session.",
        ));
    }
    let command = launch_command(&target, trust, prompt);
    let created =
        if let Some(session) = busiest_tmux_session(&runtime_state.discovery, &target).await {
            match create_window(&target, &session, &cwd, &command).await {
                Ok(created) => created,
                Err(error) if session_gone(&target, &session).await => {
                    let name = format!("rc-troll-{runtime}-{:08x}", rand::random::<u32>());
                    create_session(&target, &name, &cwd, &command).await?
                }
                Err(error) => return Err(error),
            }
        } else {
            let name = format!("rc-troll-{runtime}-{:08x}", rand::random::<u32>());
            create_session(&target, &name, &cwd, &command).await?
        };
    let outcome = wait(&runtime_state.discovery, &target, &created, trust).await;
    match outcome {
        Ok(row) => {
            let starter_name = starter.map_or("", |starter| starter.name.as_str());
            let detail = format!(
                "host={} runtime={} starter={starter_name} session={} cwd={} trust={trust}",
                target.host_name, runtime, row.session_id, cwd
            );
            app.trust.record(context, "session.start", "allow", &detail);
            Ok(json!({"session": row.public()}))
        }
        Err(error) => {
            kill(&target, &created).await;
            Err(error)
        }
    }
}

pub async fn start(
    State(app): State<Arc<App>>,
    Extension(context): Extension<Context>,
    body: Bytes,
) -> Response {
    // A lost client must not stop the start between the window and its cleanup.
    let work = to_the_end(async move { run(&app, context, &body).await });
    match work.await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Discovery,
        web::{router, tests::test_app},
    };
    use axum::{body::Body, http::Request};
    use std::sync::Arc;
    use tower::util::ServiceExt;

    async fn call(app: &Arc<App>, token: &str, body: &str) -> (u16, Value) {
        let request = Request::builder()
            .method("POST")
            .uri("/api/sessions")
            .header("host", "127.0.0.1:8788")
            .header("origin", "http://127.0.0.1:8788")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn the_owner_and_a_phone_can_start_a_session() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = folder.path().into();
        let trust = Arc::new(crate::auth::Trust::open(folder.path()).unwrap());
        let phone = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let app = test_app(&config, Discovery::new(config.clone()), trust.clone());
        let body = r#"{"host":"Local","runtime":"claude","cwd":"relative"}"#;
        assert_eq!(call(&app, trust.agent_token(), body).await.0, 401);
        let (status, answer) = call(&app, &phone, "{}").await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("invalid_request"))
        );
        let (status, answer) = call(&app, &phone, body).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("cwd")));
        let owner = trust.owner_fragment().to_owned();
        let (status, answer) = call(&app, &owner, "{}").await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("invalid_request"))
        );
        let (status, answer) = call(
            &app,
            &owner,
            r#"{"host":"nowhere","runtime":"claude","cwd":"/"}"#,
        )
        .await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("host")));
        let (status, answer) = call(
            &app,
            &owner,
            r#"{"host":"Local","runtime":"other","cwd":"/"}"#,
        )
        .await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("runtime")));
        let (status, answer) = call(&app, &owner, body).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("cwd")));
    }

    fn target_for(runtime: &'static str, binary: &str) -> Target {
        Target {
            host_name: "Local".into(),
            host: Host::local(),
            tmux: "tmux".into(),
            runtime,
            binary: binary.into(),
            function: String::new(),
            shell: String::new(),
            args: Vec::new(),
        }
    }

    #[test]
    fn the_command_quotes_the_binary_and_adds_only_the_codex_flag() {
        let plain = launch_command(&target_for("claude", "/opt/My Tools/claude"), false, "");
        assert!(plain.contains("'/opt/My Tools/claude'"), "{plain}");
        assert!(!plain.contains("bypass"), "{plain}");
        let with_trust = launch_command(&target_for("codex", "codex"), true, "");
        assert!(
            with_trust.ends_with("--dangerously-bypass-hook-trust"),
            "{with_trust}"
        );
        assert!(!launch_command(&target_for("codex", "codex"), false, "").contains("bypass"));
        assert!(!launch_command(&target_for("pi", "pi"), true, "").contains("bypass"));
        assert!(
            launch_command(&target_for("claude", "~/bin/claude"), false, "").starts_with("env ")
        );
        assert!(
            launch_command(&target_for("claude", "~/bin/claude"), false, "")
                .contains("\"$HOME\"/'bin/claude'")
        );
        let asked = launch_command(
            &target_for("codex", "codex"),
            true,
            "Fix the tests, then stop",
        );
        assert!(
            asked.ends_with("--dangerously-bypass-hook-trust -- 'Fix the tests, then stop'"),
            "{asked}"
        );
        let dash = launch_command(&target_for("claude", "claude"), false, "-look");
        assert!(dash.ends_with("-- '-look'"), "{dash}");
    }

    #[test]
    fn a_starter_passes_its_args_before_the_runtime_flags_and_quotes_a_function() {
        let mut target = target_for("codex", "codex-avery");
        target.function = "codex-avery".into();
        target.shell = "zsh".into();
        target.args = vec!["--yes".into(), "two words".into()];
        let command = launch_command(&target, true, "Fix the tests");
        assert!(
            command.contains("'zsh' -ic 'codex-avery \"$@\"' 'rc-troll-start' '--yes' 'two words'"),
            "{command}"
        );
        assert!(
            command.ends_with("--dangerously-bypass-hook-trust -- 'Fix the tests'"),
            "{command}"
        );
    }

    #[test]
    fn a_trust_prompt_is_read_only_for_the_agent_that_owns_it() {
        let claude = "Trust this folder?\n\n ❯ No, exit\n   Yes, I trust this folder";
        assert_eq!(trust_prompt("claude", claude), Some(Prompt::ClaudeFolder));
        let old = "Do you trust the files in this folder?\n Yes, I trust this folder";
        assert_eq!(trust_prompt("claude", old), Some(Prompt::ClaudeFolder));
        assert_eq!(trust_prompt("claude", "Trust this folder?"), None);
        assert_eq!(trust_prompt("codex", claude), None);
        let codex = "Hooks need review\n1 hook is new or changed.\n1. Review hooks\n2. Trust all and continue";
        assert_eq!(trust_prompt("codex", codex), Some(Prompt::CodexHooks));
        assert_eq!(trust_prompt("codex", "Hooks need review"), None);
        assert_eq!(trust_prompt("claude", codex), None);
        assert_eq!(trust_prompt("pi", claude), None);
    }

    #[test]
    fn the_target_uses_the_configured_binary_and_refuses_unknown_hosts() {
        let mut config = Config::default();
        config.agents.claude_bin = "/opt/claude".into();
        config.remote.push(crate::config::RemoteConfig {
            name: "office".into(),
            ssh: "office".into(),
            claude_bin: "/remote/claude".into(),
            codex_bin: "/remote/codex".into(),
            tmux_bin: "/remote/tmux".into(),
            ..Default::default()
        });
        let local = target(&config, "Local", "claude", None).unwrap();
        assert_eq!(
            (local.host_name.as_str(), local.binary.as_str()),
            ("Local", "/opt/claude")
        );
        let remote = target(&config, "office", "codex", None).unwrap();
        assert_eq!(
            (
                remote.host_name.as_str(),
                remote.binary.as_str(),
                remote.tmux.as_str()
            ),
            ("office", "/remote/codex", "/remote/tmux")
        );
        assert_eq!(target(&config, "office", "pi", None).unwrap().binary, "pi");
        assert_eq!(
            target(&config, "nowhere", "claude", None).unwrap_err().code,
            "host"
        );
    }

    #[tokio::test]
    async fn the_folder_must_be_an_absolute_existing_directory() {
        let folder = tempfile::tempdir().unwrap();
        let host = Host::local();
        let resolved = resolve_cwd(&host, "Local", folder.path().to_str().unwrap())
            .await
            .unwrap();
        assert!(resolved.starts_with('/'));
        assert_eq!(
            resolve_cwd(&host, "Local", "relative")
                .await
                .unwrap_err()
                .code,
            "cwd"
        );
        assert_eq!(
            resolve_cwd(&host, "Local", "/no/such/rc-troll-folder")
                .await
                .unwrap_err()
                .code,
            "cwd"
        );
    }

    #[test]
    fn the_busiest_session_gets_the_new_window_and_ties_are_stable() {
        let panes = "%1\twork\n%2\twork\n%3\tother\n%4\twork\n%5\tother\n";
        assert_eq!(
            busiest_session(&["%2".into(), "%4".into(), "%3".into()], panes).as_deref(),
            Some("work")
        );
        let tied = "%1\tbeta\n%2\talpha\n";
        assert_eq!(
            busiest_session(&["%1".into(), "%2".into()], tied).as_deref(),
            Some("alpha")
        );
        assert_eq!(busiest_session(&[], panes), None);
        assert_eq!(busiest_session(&["%99".into()], panes), None);
    }

    #[test]
    fn tmux_identities_accept_only_their_own_shape() {
        assert!(valid_target("$12", '$'));
        assert!(valid_target("%3", '%'));
        for bad in ["", "$", "%1", "$1;rm", "12", "$12:"] {
            assert!(!valid_target(bad, '$'), "{bad}");
        }
    }
}
