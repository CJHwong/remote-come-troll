//! Check the local installation and name what needs attention.
//!
//! The doctor only reads and probes. It creates the state and log directories so
//! a first run can succeed, and it never prints identity contents.
use crate::{config::Config, connect, transport};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_millis(500);

pub fn run(config_path: Option<&Path>, port: Option<u16>) -> Result<(), String> {
    let mut failed = false;
    macro_rules! report {
        ($ok:expr, $name:expr, $detail:expr) => {{
            println!(
                "{} {:<10} {}",
                if $ok { "ok  " } else { "fail" },
                $name,
                $detail
            );
            if !$ok {
                failed = true;
            }
        }};
    }
    macro_rules! warn {
        ($name:expr, $detail:expr) => {{
            println!("warn {:<10} {}", $name, $detail);
        }};
    }

    let path = match config_path {
        Some(path) => path.to_owned(),
        None => rc_troll_config::default_path()?,
    };
    let config = match Config::load_with(Some(&path), port, &[]) {
        Ok(config) => {
            report!(true, "config", path.display().to_string());
            config
        }
        Err(error) => {
            println!("fail {:<10} {}: {error}", "config", path.display());
            return Err("doctor found problems".into());
        }
    };

    let state = &config.agents.state_dir;
    report!(writable(state), "state", format!("{}", state.display()));

    let logs = state.join("logs");
    report!(writable(&logs), "logs", format!("{}", logs.display()));

    let identity = &config.connect.pipe_identity;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    match fs::symlink_metadata(identity) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            let owner = meta.uid() == uid;
            report!(
                meta.is_file() && owner && meta.mode() & 0o077 == 0,
                "identity",
                format!("{} (owner-only)", identity.display())
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = identity.parent().unwrap_or(Path::new("."));
            report!(
                writable(parent),
                "identity",
                format!("{} (not created yet)", identity.display())
            );
        }
        Err(error) => report!(false, "identity", error.to_string()),
    }

    match connect::pipe_program(&config.connect.pipe_path) {
        Some(program) => report!(true, "pipe", program.display().to_string()),
        None => report!(
            false,
            "pipe",
            "rc-troll-pipe is not in the app bundle, PATH, or ~/.local/bin".to_owned()
        ),
    }

    for tool in std::iter::once("tmux").chain(rc_troll_agents::all().map(|agent| agent.program())) {
        match transport::local_program(tool) {
            Some(path) => report!(true, tool, path.display().to_string()),
            None if optional(tool) => report!(true, tool, "not installed (optional)"),
            None => warn!(tool, "not found on PATH"),
        }
    }

    // Plugin registrations live in client-managed caches. The absence of
    // legacy settings hooks is normal for a marketplace installation.
    if state
        .join("marketplace/.claude-plugin/marketplace.json")
        .is_file()
    {
        report!(
            state.join("bin/rc-troll").is_file(),
            "recorder",
            "native marketplace · run rc-troll setup for per-profile status"
        );
        report!(
            state.join("bin/rc-troll").is_file(),
            "stream",
            "SSH event helper"
        );
    } else {
        for root in &config.agents.claude_config_dirs {
            hook_check(&root.join("settings.json"), "hook claude", &mut failed);
        }
        hook_check(
            &config.agents.codex_home.join("hooks.json"),
            "hook codex",
            &mut failed,
        );
        warn!(
            "plugins",
            "run rc-troll setup to inspect marketplace registrations"
        );
    }

    match port_state(&config.server.host, config.server.port) {
        Ok(None) => report!(
            true,
            "port",
            format!("{}:{} is free", config.server.host, config.server.port)
        ),
        Ok(Some(true)) => report!(
            true,
            "port",
            format!("{}:{} is rc-troll", config.server.host, config.server.port)
        ),
        Ok(Some(false)) => warn!(
            "port",
            format!(
                "{}:{} is used by another service",
                config.server.host, config.server.port
            )
        ),
        Err(error) => warn!("port", error),
    }

    if failed {
        Err("doctor found problems".into())
    } else {
        Ok(())
    }
}

/// A machine without Pi is complete.
fn optional(tool: &str) -> bool {
    tool == rc_troll_agents::PI.program()
}

fn writable(directory: &Path) -> bool {
    if fs::create_dir_all(directory).is_err() {
        return false;
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o700));
    tempfile::NamedTempFile::new_in(directory).is_ok()
}

fn hook_check(path: &Path, needle: &str, failed: &mut bool) {
    match fs::read_to_string(path) {
        Ok(text) => {
            let count = text.matches(needle).count();
            println!(
                "{} {:<10} {} ({} registration{})",
                if count > 0 { "ok  " } else { "warn" },
                "hooks",
                path.display(),
                count,
                if count == 1 { "" } else { "s" }
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!("warn {:<10} {} (not found)", "hooks", path.display());
        }
        Err(error) => {
            println!("fail {:<10} {} ({error})", "hooks", path.display());
            *failed = true;
        }
    }
}

/// `None` means the port is free. `Some(true)` means rc-troll answers.
fn port_state(host: &str, port: u16) -> Result<Option<bool>, String> {
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolving {host}:{port}: {e}"))?;
    let mut last = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, TIMEOUT) {
            Ok(mut stream) => {
                stream
                    .set_read_timeout(Some(TIMEOUT))
                    .and_then(|()| stream.set_write_timeout(Some(TIMEOUT)))
                    .map_err(|e| e.to_string())?;
                let request = format!(
                    "GET /api/health HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(request.as_bytes());
                let mut body = Vec::new();
                let mut buffer = [0u8; 4096];
                while body.len() < 8192 {
                    match stream.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => body.extend_from_slice(&buffer[..count]),
                        Err(_) => break,
                    }
                }
                let text = String::from_utf8_lossy(&body);
                return Ok(Some(text.contains("\"service\":\"rc-troll\"")));
            }
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                last = None;
            }
            Err(error) => last = Some(error.to_string()),
        }
    }
    match last {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pi_can_be_absent_without_a_warning() {
        let absent = ["tmux", "claude", "codex", "pi"].map(optional);
        assert_eq!(absent, [false, false, false, true]);
    }

    #[test]
    fn hook_count_uses_the_native_command_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"hooks":[{"command":"/bin/rc-troll hook claude"}]}"#,
        )
        .unwrap();
        let mut failed = false;
        hook_check(&path, "hook claude", &mut failed);
        assert!(!failed);
    }
}
