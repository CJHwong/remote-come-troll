//! Start a new agent session in a new detached tmux session. The desktop owner and an
//! enrolled phone may use it, and a folder that needs trust needs an explicit choice.
use crate::{
    auth::Context,
    config::Config,
    discovery::{Discovery, Session},
    error::ApiError,
    tmux_job,
    transport::{Host, quote},
    web::App,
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
}

#[derive(Debug)]
struct Target {
    /// The name that the console and the A2A tasks use for the machine.
    host_name: String,
    host: Host,
    tmux: String,
    runtime: &'static str,
    binary: String,
}

struct Created {
    session_id: String,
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
fn launch_command(runtime: &str, binary: &str, trust: bool, prompt: &str) -> String {
    let mut words = vec![
        "env".to_owned(),
        "PATH=\"$PATH:$HOME/.local/bin:$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin\""
            .into(),
        "LANG=\"${LANG:-en_US.UTF-8}\"".into(),
        command_word(binary),
    ];
    if runtime == rc_troll_agents::CODEX.runtime() && trust {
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

fn target(config: &Config, host_name: &str, runtime: &str) -> Result<Target, ApiError> {
    if host_name == "Local" {
        let binary = match runtime {
            "claude" => config.agents.claude_bin.trim(),
            _ => runtime,
        };
        return Ok(Target {
            host_name: "Local".into(),
            host: Host::local(),
            tmux: "tmux".into(),
            runtime: rc_troll_agents::find(runtime)
                .expect("caller checked the runtime")
                .runtime(),
            binary: if binary.is_empty() {
                runtime.into()
            } else {
                binary.into()
            },
        });
    }
    let remote = config
        .remote
        .iter()
        .find(|remote| remote.name == host_name)
        .ok_or_else(|| invalid("host", format!("Unknown machine: {host_name}.")))?;
    let binary = match runtime {
        "claude" => remote.claude_bin.trim(),
        "codex" => remote.codex_bin.trim(),
        _ => "pi",
    };
    Ok(Target {
        host_name: remote.name.clone(),
        host: Host::remote(&remote.name, &remote.ssh),
        tmux: if remote.tmux_bin.trim().is_empty() {
            "tmux".into()
        } else {
            remote.tmux_bin.clone()
        },
        runtime: rc_troll_agents::find(runtime)
            .expect("caller checked the runtime")
            .runtime(),
        binary: if binary.is_empty() {
            runtime.into()
        } else {
            binary.into()
        },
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

async fn create(
    target: &Target,
    session_name: &str,
    cwd: &str,
    command: &str,
) -> Result<Created, ApiError> {
    let format = "#{session_id}\t#{pane_id}";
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
        command,
    ];
    let created = if tmux_job::applies(&target.host, &target.tmux).await {
        tmux_job::run(&target.tmux, &args, TMUX_TIMEOUT).await
    } else {
        tmux_run(&target.host, &target.tmux, &args, TMUX_TIMEOUT).await
    };
    let created = created
        .map_err(|error| ApiError::new(502, "tmux", format!("Could not start tmux: {error}")))?;
    let created = created.trim_end_matches(['\n', '\r']);
    let Some((session_id, pane_id)) = created.split_once('\t') else {
        return Err(ApiError::new(
            502,
            "tmux",
            "tmux returned an unexpected session identity.",
        ));
    };
    if !valid_target(session_id, '$') || !valid_target(pane_id, '%') {
        return Err(ApiError::new(
            502,
            "tmux",
            "tmux returned an unexpected session identity.",
        ));
    }
    Ok(Created {
        session_id: session_id.into(),
        pane_id: pane_id.into(),
    })
}

async fn kill(target: &Target, session_id: &str) {
    let _ = tmux_run(
        &target.host,
        &target.tmux,
        &["kill-session", "-t", session_id],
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
            Ok(Some(row)) if row.runtime == target.runtime => return Ok(row),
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
        if tmux_run(
            &target.host,
            &target.tmux,
            &["has-session", "-t", &created.session_id],
            TMUX_TIMEOUT,
        )
        .await
        .is_err()
        {
            return Err(ApiError::new(
                502,
                "agent_start",
                format!(
                    "The {} agent exited before it started a session. Check that it is installed and its plugin is enabled.",
                    target.runtime
                ),
            ));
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
            return Err(ApiError::new(
                504,
                "timeout",
                "The session did not appear in time. Check the agent and its hooks.",
            ));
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
    let runtime = request.runtime.trim();
    let Some(agent) = rc_troll_agents::find(runtime) else {
        return Err(invalid("runtime", "The agent must be claude, codex or pi."));
    };
    let runtime = agent.runtime();
    let host_name = request.host.trim();
    if host_name.is_empty() {
        return Err(invalid(
            "host",
            "The machine must be Local or a configured remote.",
        ));
    }
    let runtime_state = app.runtime.borrow().clone();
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
    let target = target(&runtime_state.config, host_name, runtime)?;
    let cwd = resolve_cwd(&target.host, &target.host_name, request.cwd.trim()).await?;
    let trust = request.trust;
    if runtime == rc_troll_agents::CODEX.runtime() && prompt.is_empty() {
        return Err(invalid(
            "prompt",
            "Codex needs a first message to create a session.",
        ));
    }
    let command = launch_command(runtime, &target.binary, trust, prompt);
    let session_name = format!("rc-troll-{runtime}-{:08x}", rand::random::<u32>());
    let created = create(&target, &session_name, &cwd, &command).await?;
    let outcome = wait(&runtime_state.discovery, &target, &created, trust).await;
    match outcome {
        Ok(row) => {
            let detail = format!(
                "host={} runtime={} cwd={} trust={}",
                target.host_name, runtime, cwd, trust
            );
            app.trust.record(context, "session.start", "allow", &detail);
            Ok(json!({"session": row.public()}))
        }
        Err(error) => {
            kill(&target, &created.session_id).await;
            Err(error)
        }
    }
}

pub async fn start(
    State(app): State<Arc<App>>,
    Extension(context): Extension<Context>,
    body: Bytes,
) -> Response {
    match run(&app, context, &body).await {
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

    #[test]
    fn the_command_quotes_the_binary_and_adds_only_the_codex_flag() {
        let plain = launch_command("claude", "/opt/My Tools/claude", false, "");
        assert!(plain.contains("'/opt/My Tools/claude'"), "{plain}");
        assert!(!plain.contains("bypass"), "{plain}");
        let with_trust = launch_command("codex", "codex", true, "");
        assert!(
            with_trust.ends_with("--dangerously-bypass-hook-trust"),
            "{with_trust}"
        );
        assert!(!launch_command("codex", "codex", false, "").contains("bypass"));
        assert!(!launch_command("pi", "pi", true, "").contains("bypass"));
        assert!(launch_command("claude", "~/bin/claude", false, "").starts_with("env "));
        assert!(
            launch_command("claude", "~/bin/claude", false, "").contains("\"$HOME\"/'bin/claude'")
        );
        let asked = launch_command("codex", "codex", true, "Fix the tests, then stop");
        assert!(
            asked.ends_with("--dangerously-bypass-hook-trust -- 'Fix the tests, then stop'"),
            "{asked}"
        );
        let dash = launch_command("claude", "claude", false, "-look");
        assert!(dash.ends_with("-- '-look'"), "{dash}");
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
        let local = target(&config, "Local", "claude").unwrap();
        assert_eq!(
            (local.host_name.as_str(), local.binary.as_str()),
            ("Local", "/opt/claude")
        );
        let remote = target(&config, "office", "codex").unwrap();
        assert_eq!(
            (
                remote.host_name.as_str(),
                remote.binary.as_str(),
                remote.tmux.as_str()
            ),
            ("office", "/remote/codex", "/remote/tmux")
        );
        assert_eq!(target(&config, "office", "pi").unwrap().binary, "pi");
        assert_eq!(
            target(&config, "nowhere", "claude").unwrap_err().code,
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
    fn tmux_identities_accept_only_their_own_shape() {
        assert!(valid_target("$12", '$'));
        assert!(valid_target("%3", '%'));
        for bad in ["", "$", "%1", "$1;rm", "12", "$12:"] {
            assert!(!valid_target(bad, '$'), "{bad}");
        }
    }
}
