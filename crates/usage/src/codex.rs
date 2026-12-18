//! Codex: `account/rateLimits/read` on `codex app-server`. The reply is JSON
//! with a published schema (`codex app-server generate-json-schema`).
use crate::process::Lines;
use crate::{Probe, Span, Tools, Window};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_MINUTES: u64 = 300;
const WEEK_MINUTES: u64 = 10_080;

pub(crate) fn probe(tools: &Tools) -> Probe {
    let Some(codex) = tools.find("codex") else {
        return Probe::Missing {
            reason: "codex is not installed".into(),
        };
    };
    let mut command = tools.command(codex);
    // Hooks stay off so the probe never records a session in the panel.
    command.args([
        "app-server",
        "--stdio",
        "--disable",
        "hooks",
        "-c",
        "check_for_update_on_startup=false",
    ]);
    match read_limits(command).and_then(|result| parse(&result)) {
        Ok(windows) => Probe::Working { windows },
        Err(reason) => Probe::Failing { reason },
    }
}

fn read_limits(command: Command) -> Result<Value, String> {
    let mut server = Lines::start(command, TIMEOUT)?;
    let initialize = json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "rc-troll", "version": env!("CARGO_PKG_VERSION")}}});
    call(&mut server, &initialize)?;
    let read = json!({"id": 2, "method": "account/rateLimits/read", "params": {"excludeResetCreditDetails": true}});
    call(&mut server, &read)
}

/// Sends one request and returns its result. Notifications in between are skipped.
fn call(server: &mut Lines, request: &Value) -> Result<Value, String> {
    server.send(&request.to_string())?;
    loop {
        let reply: Value =
            serde_json::from_str(&server.next()?).map_err(|e| format!("codex app-server: {e}"))?;
        if reply["id"] != request["id"] {
            continue;
        }
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(format!(
                "{}: {message}",
                request["method"].as_str().unwrap_or_default()
            ));
        }
        return Ok(reply["result"].clone());
    }
}

pub(crate) fn parse(result: &Value) -> Result<Vec<Window>, String> {
    let limits = &result["rateLimits"];
    let windows: Vec<Window> = [&limits["primary"], &limits["secondary"]]
        .into_iter()
        .filter_map(window)
        .collect();
    if windows.is_empty() {
        return Err("rateLimits has no 5-hour or weekly window".into());
    }
    Ok(windows)
}

fn window(limit: &Value) -> Option<Window> {
    let span = match limit["windowDurationMins"].as_u64()? {
        SESSION_MINUTES => Span::Session,
        WEEK_MINUTES => Span::Weekly,
        _ => return None,
    };
    Some(Window {
        span,
        model: None,
        used_percent: limit["usedPercent"]
            .as_f64()
            .filter(|p| p.is_finite())?
            .clamp(0.0, 100.0),
        resets_at: limit["resetsAt"].as_i64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_windows_from_the_captured_reply() {
        let reply: Value =
            serde_json::from_str(include_str!("../tests/fixtures/codex-rate-limits.json")).unwrap();
        let windows = parse(&reply["result"]).unwrap();
        assert_eq!(
            windows,
            vec![
                Window {
                    span: Span::Session,
                    model: None,
                    used_percent: 1.0,
                    resets_at: Some(1_797_609_247)
                },
                Window {
                    span: Span::Weekly,
                    model: None,
                    used_percent: 52.0,
                    resets_at: Some(1_797_997_443)
                },
            ]
        );
    }

    #[test]
    fn skips_unknown_window_lengths() {
        let result = json!({"rateLimits": {"primary": {"usedPercent": 5, "windowDurationMins": 60}, "secondary": null}});
        assert!(parse(&result).is_err());
    }

    #[test]
    fn a_fake_server_answers_through_the_real_conversation() {
        // The same two calls, against a shell script that speaks the protocol.
        let script = r#"read a; echo '{"method":"note"}'; echo '{"id":1,"result":{}}'; read b; echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":7,"windowDurationMins":10080,"resetsAt":9}}}}'"#;
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        let windows = read_limits(command).and_then(|r| parse(&r)).unwrap();
        assert_eq!(
            windows,
            vec![Window {
                span: Span::Weekly,
                model: None,
                used_percent: 7.0,
                resets_at: Some(9)
            }]
        );
    }

    #[test]
    fn an_rpc_error_becomes_the_reason() {
        let script = r#"read a; echo '{"id":1,"result":{}}'; read b; echo '{"id":2,"error":{"message":"not logged in"}}'"#;
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        assert_eq!(
            read_limits(command),
            Err("account/rateLimits/read: not logged in".into())
        );
    }
}
