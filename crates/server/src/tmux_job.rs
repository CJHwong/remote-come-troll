//! Start the first tmux session of this Mac outside the energy group of the app.
//!
//! macOS charges energy to the group that launched a process, and a tmux server keeps the
//! group of its first client. A server that the app starts directly makes macOS charge the
//! app for each agent, build and test in tmux. A launchd job has its own group.
use crate::transport::{Host, local_path, local_program, quote};
use std::{fs, path::Path, time::Duration};
use tokio::time::{Instant, sleep};

const APP: &str = "io.github.cjhwong.remotecometroll";
const LAUNCHCTL: &str = "/bin/launchctl";
const LAUNCHCTL_TIMEOUT: u64 = 10;
/// launchd gives a job 256 open files, which is too low for a build in a pane.
const OPEN_FILES: u32 = 10240;
/// What tmux and a login shell need. `TMUX_TMPDIR` selects the server, so a job without it
/// can reach another one.
const KEPT: [&str; 11] = [
    "HOME",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "SHELL",
    "SSH_AUTH_SOCK",
    "TERM",
    "TMPDIR",
    "TMUX_TMPDIR",
    "USER",
    "XDG_CONFIG_HOME",
];

/// `rc-troll serve` can run over ssh, where no desktop session can hold the job. Only the
/// app has this name, which LaunchServices gives it.
fn launched_as_app(service: Option<&str>) -> bool {
    service
        .and_then(|name| name.strip_prefix("application."))
        .is_some_and(|name| name.starts_with(APP))
}

fn reports_no_server(error: &str) -> bool {
    error.contains("no server running")
        || (error.contains("error connecting to") && error.contains("No such file or directory"))
}

/// A running server keeps its group, so a job helps only the command that starts the server.
pub async fn applies(host: &Host, binary: &str) -> bool {
    let service = std::env::var("XPC_SERVICE_NAME").ok();
    if !matches!(host, Host::Local) || !launched_as_app(service.as_deref()) {
        return false;
    }
    host.run(&[binary, "list-sessions"], None, LAUNCHCTL_TIMEOUT)
        .await
        .is_ok_and(|output| {
            !output.status.success() && reports_no_server(&String::from_utf8_lossy(&output.stderr))
        })
}

fn environment() -> Vec<(String, String)> {
    let mut variables: Vec<_> = KEPT
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    variables.push(("PATH".into(), local_path().to_string_lossy().into_owned()));
    // Without a UTF-8 locale, tmux prints `_` for the tab between the new identities.
    let language = std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into());
    variables.push(("LANG".into(), language));
    variables
}

/// A first message can hold characters that a plist cannot, so the command stays in a script.
fn script(folder: &str, variables: &[(String, String)], command: &[&str]) -> String {
    let mut text = format!("ulimit -Sn {OPEN_FILES}\n");
    for (name, value) in variables {
        text.push_str(&format!("export {name}={}\n", quote(value)));
    }
    let words: Vec<_> = command.iter().map(|word| quote(word)).collect();
    let file = |name: &str| quote(&format!("{folder}/{name}"));
    text.push_str(&format!(
        "{} >{} 2>{}\necho $? >{}\n",
        words.join(" "),
        file("output"),
        file("error"),
        file("status"),
    ));
    text
}

fn plist(label: &str, script: &str) -> String {
    let script = script
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{label}</string>
<key>ProgramArguments</key><array><string>/bin/sh</string><string>{script}</string></array>
<key>RunAtLoad</key><true/>
<key>LaunchOnlyOnce</key><true/>
<key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
    )
}

async fn launchctl(args: &[&str]) -> Result<(), String> {
    let mut command = vec![LAUNCHCTL];
    command.extend_from_slice(args);
    let output = Host::local().run(&command, None, LAUNCHCTL_TIMEOUT).await?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!("launchctl {}: {}", args[0], error.trim()))
}

async fn finished(folder: &Path, seconds: u64) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    loop {
        let status = read("status");
        if status == "0\n" {
            return Ok(read("output"));
        }
        if status.ends_with('\n') {
            return Err(read("error").trim().to_owned());
        }
        if Instant::now() >= deadline {
            return Err(format!("the tmux job did not finish in {seconds} s"));
        }
        sleep(Duration::from_millis(20)).await;
    }
}

async fn run_job(args: Vec<String>, seconds: u64) -> Result<String, String> {
    let (binary, rest) = args.split_first().ok_or("empty command")?;
    let binary = local_program(binary).ok_or_else(|| format!("could not find {binary}"))?;
    let binary = binary.to_string_lossy();
    let mut command = vec![binary.as_ref()];
    command.extend(rest.iter().map(String::as_str));

    // Only this user can open the folder, and the first message leaves the disk with it.
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
    let label = format!("{APP}.tmux.{:08x}", rand::random::<u32>());
    let text = script(&folder.path().to_string_lossy(), &environment(), &command);
    fs::write(path("start.sh"), text).map_err(|error| error.to_string())?;
    fs::write(path("job.plist"), plist(&label, &path("start.sh")))
        .map_err(|error| error.to_string())?;

    // SAFETY: getuid has no arguments, cannot fail and does not touch memory.
    let domain = format!("gui/{}", unsafe { libc::getuid() });
    launchctl(&["bootstrap", &domain, &path("job.plist")]).await?;
    let result = finished(folder.path(), seconds).await;
    // The tmux server is a daemon in its own session, so it outlives the job.
    if let Err(error) = launchctl(&["bootout", &format!("{domain}/{label}")]).await {
        tracing::warn!(%error, "could not remove the tmux start job");
    }
    result
}

/// Run one tmux command in a launchd job and return its output.
pub async fn run(binary: &str, args: &[&str], seconds: u64) -> Result<String, String> {
    let command = std::iter::once(binary)
        .chain(args.iter().copied())
        .map(String::from)
        .collect();
    // A client that disconnects drops the request. The job must still be removed.
    tokio::spawn(run_job(command, seconds))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_app_uses_a_job() {
        assert!(launched_as_app(Some(
            "application.io.github.cjhwong.remotecometroll.408501717.433112848"
        )));
        for other in [None, Some("0"), Some("application.com.mitchellh.ghostty.1")] {
            assert!(!launched_as_app(other), "{other:?}");
        }
    }

    #[test]
    fn only_a_missing_server_needs_a_job() {
        assert!(reports_no_server(
            "no server running on /tmp/tmux-501/default"
        ));
        assert!(reports_no_server(
            "error connecting to /tmp/tmux-501/default (No such file or directory)"
        ));
        assert!(!reports_no_server(
            "error connecting to /tmp/tmux-501/default (Permission denied)"
        ));
        assert!(!reports_no_server("no sessions"));
    }

    #[test]
    fn the_script_keeps_each_word_and_reports_output_error_and_status() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_str().unwrap();
        let message = "it's $HOME `id`\n\u{1b}[31m <&> 中文";
        let variables = [("WORD".to_owned(), "a 'b' $c".to_owned())];
        let run = |command: &[&str]| {
            let file = folder.path().join("start.sh");
            fs::write(&file, script(path, &variables, command)).unwrap();
            assert!(
                std::process::Command::new("/bin/sh")
                    .arg(file)
                    .status()
                    .unwrap()
                    .success()
            );
            ["output", "error", "status"]
                .map(|name| fs::read_to_string(folder.path().join(name)).unwrap())
        };
        assert_eq!(
            run(&["/usr/bin/printf", "%s", message]),
            [message, "", "0\n"]
        );
        assert_eq!(
            run(&["/bin/sh", "-c", "echo \"$WORD\"; echo bad >&2; exit 3"]),
            ["a 'b' $c\n", "bad\n", "3\n"]
        );
    }
}
