//! Resolve the client that belongs to a single interactive SSH or Mosh login.
//! The most recently used window can belong to a different terminal.
use crate::{commands, model};
use std::{
    collections::HashMap,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    client: u32,
    pane: String,
    root: u32,
    pid: u32,
    start: String,
    agent: String,
}

fn belongs(mut pid: u32, marker: &str, table: &HashMap<u32, model::Process>) -> bool {
    for _ in 0..64 {
        if pid <= 1 {
            return false;
        }
        let Some(p) = table.get(&pid) else {
            return false;
        };
        if commands::arguments(pid).is_ok_and(|args| args.iter().any(|a| a == marker)) {
            return true;
        }
        pid = p.parent;
    }
    false
}

fn agent(app: &str, pid: u32) -> bool {
    if matches!(app, "claude" | "codex") {
        return true;
    }
    let mut parts = app.split('.');
    app.starts_with("2.")
        && parts.clone().count() == 3
        && parts.all(|p| p.parse::<u32>().is_ok())
        && Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .is_ok_and(|out| {
                out.status.success()
                    && Path::new(String::from_utf8_lossy(&out.stdout).trim())
                        .file_name()
                        .is_some_and(|name| name == "claude")
            })
}

fn command(socket: &str) -> Command {
    let mut c = Command::new("tmux");
    if !socket.is_empty() {
        c.args(["-S", socket]);
    }
    c
}

pub fn target(socket: &str, marker: &str) -> io::Result<Option<Target>> {
    let listing = command(socket).args(["list-clients","-F",
        "#{client_pid}\t#{pane_id}\t#{pane_pid}\t#{client_key_table}\t#{?client_tty,1,0}#{pane_in_mode}#{pane_dead}#{client_readonly}#{client_control_mode}\t#{pane_current_command}\t#{@window_sidebar}"])
        .stdin(Stdio::null()).output()?;
    if !listing.status.success() {
        return Ok(None);
    }
    let processes = model::processes()?;
    let mut found = None;
    for line in String::from_utf8_lossy(&listing.stdout).lines() {
        let fields = line.split('\t').collect::<Vec<_>>();
        let [client, pane, root, "root", "10000", app, ""] = fields.as_slice() else {
            continue;
        };
        let (Ok(client), Ok(root)) = (client.parse::<u32>(), root.parse::<u32>()) else {
            continue;
        };
        if !belongs(client, marker, &processes) {
            continue;
        }
        let pid = commands::foreground(root, &processes);
        let Some(proc) = processes.get(&pid) else {
            continue;
        };
        if !agent(app, pid) {
            continue;
        }
        if found.is_some() {
            return Ok(None);
        }
        found = Some(Target {
            client,
            pane: pane.to_string(),
            root,
            pid,
            start: proc.started.clone(),
            agent: app.to_string(),
        });
    }
    Ok(found)
}

pub fn insert(socket: &str, marker: &str, original: &Target, path: &Path) -> io::Result<()> {
    let mut random = [0u8; 16];
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let buffer = format!("rct-image-{:032x}", u128::from_ne_bytes(random));
    let result = (|| {
        let mut child = command(socket)
            .args(["load-buffer", "-b", &buffer, "-"])
            .stdin(Stdio::piped())
            .spawn()?;
        let written = child
            .stdin
            .take()
            .unwrap()
            .write_all(path.as_os_str().as_encoded_bytes());
        if !child.wait()?.success() {
            return Err(io::Error::other("Could not stage tmux buffer"));
        }
        written?;
        if target(socket, marker)?.as_ref() != Some(original) {
            return Err(io::Error::other("Focused agent changed"));
        }
        let status = command(socket)
            .args([
                "paste-buffer",
                "-d",
                "-p",
                "-b",
                &buffer,
                "-t",
                &original.pane,
            ])
            .status()?;
        if !status.success() {
            return Err(io::Error::other("Could not paste image"));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = command(socket)
            .args(["delete-buffer", "-b", &buffer])
            .output();
    }
    result
}

#[test]
fn only_agent_commands_are_eligible() {
    assert!(agent("claude", 1) && agent("codex", 1));
    for name in ["zsh", "vim", "2.0", "2.other.1", "2.3.4", "codex-tool"] {
        assert!(!agent(name, 1));
    }
}
