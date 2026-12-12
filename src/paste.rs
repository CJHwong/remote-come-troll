//! The terminal on the user's computer owns the clipboard. The receiving
//! machine must identify this particular login before any bytes are uploaded.
mod relay;
use clap::{Args, ValueEnum};
use rc_troll_server::images;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq)]
enum Via {
    Ssh,
    Mosh,
    MoshTailcat,
}

#[derive(Args)]
pub struct Attach {
    /// SSH alias for the machine running tmux.
    host: String,
    /// Attach to the given session. Defaults to the usual tmux selection.
    session: Option<String>,
    #[arg(long, value_enum, default_value = "ssh")]
    via: Via,
    #[arg(long, default_value = "")]
    socket: String,
    /// Start a login shell. You can enter tmux after connecting.
    #[arg(long, conflicts_with = "session")]
    shell: bool,
    /// Run tmux with the remaining arguments instead of attach-session.
    #[arg(long, num_args = 0.., allow_hyphen_values = true, conflicts_with_all = ["session", "shell"])]
    tmux: Option<Vec<String>>,
}
#[derive(Args)]
pub struct Paste {
    host: String,
    /// A unique identifier supplied by the interactive login wrapper.
    marker: String,
    #[arg(long)]
    tailcat: bool,
    #[arg(long, default_value = "")]
    socket: String,
}
#[derive(Args)]
pub struct Receive {
    marker: String,
    size: usize,
    #[arg(long, default_value = "")]
    socket: String,
}
fn marker_ok(marker: &str) -> bool {
    marker
        .strip_prefix("paste-login-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn login(host: &str, socket: &str) -> Result<(), String> {
    if !rc_troll_config::valid_alias(host)
        || (!socket.is_empty()
            && (!socket.starts_with('/') || socket.chars().any(char::is_control)))
    {
        return Err("Choose a valid SSH alias and absolute tmux socket path.".into());
    }
    Ok(())
}

pub fn attach(opts: Attach) -> Result<(), String> {
    login(&opts.host, &opts.socket)?;
    let marker = format!("paste-login-{:032x}", rand::random::<u128>());
    // Keep a waiting shell with the login marker as argv[0]. Tailcat sees
    // that shell instead of tmux, so relay the saved colour replies on the
    // remote end when its helper is installed.
    let script = if opts.shell {
        r#""${SHELL:-/bin/sh}" -l; exit $?"#
    } else {
        r#"export PATH="$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin"
if [ -n "${MOSH_TAILCAT_COLOURS:-}" ] && command -v mosh-tailcat >/dev/null; then
    mosh-tailcat colours -- tmux "$@"
else
    tmux "$@"
fi
exit $?"#
    };
    let mut args = vec!["sh".to_owned(), "-c".into(), script.into(), marker.clone()];
    if !opts.shell && !opts.socket.is_empty() {
        args.extend(["-S".into(), opts.socket.clone()]);
    }
    if let Some(custom) = opts.tmux {
        args.extend(custom);
    } else if !opts.shell {
        args.extend(["-u".into(), "attach-session".into()]);
        if let Some(name) = opts.session {
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err("Invalid tmux session".into());
            }
            args.extend(["-t".into(), name]);
        }
    }
    let mut cmd = match opts.via {
        Via::Ssh => {
            let mut c = Command::new("ssh");
            c.args(["-tt", &opts.host])
                .arg(args.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" "));
            c
        }
        Via::Mosh => {
            let mut c = Command::new("mosh");
            // Mosh's option parser otherwise consumes sh -c and tmux -u.
            c.args(["--", &opts.host]).args(&args);
            c
        }
        Via::MoshTailcat => {
            let mut c = Command::new("mosh-tailcat");
            c.args([&opts.host, "--"]).args(&args);
            c
        }
    };
    let mut worker = Command::new(env::current_exe().map_err(|e| e.to_string())?);
    worker.args(["paste-image", &opts.host, &marker]);
    if opts.via == Via::MoshTailcat {
        worker.arg("--tailcat");
    }
    if !opts.socket.is_empty() {
        worker.args(["--socket", &opts.socket]);
    }
    relay::run(&mut cmd, &mut worker).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn clipboard() -> Result<Option<Vec<u8>>, String> {
    rc_troll_macos::clipboard_png()
}
#[cfg(not(target_os = "macos"))]
fn clipboard() -> Result<Option<Vec<u8>>, String> {
    let mut c = if env::var_os("WAYLAND_DISPLAY").is_some() {
        let mut c = Command::new("wl-paste");
        c.args(["--no-newline", "--type", "image/png"]);
        c
    } else if env::var_os("DISPLAY").is_some() {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard", "-target", "image/png", "-out"]);
        c
    } else {
        return Ok(None);
    };
    let Ok(mut child) = c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return Ok(None);
    };
    let mut bytes = vec![];
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(images::MAX_SOURCE as u64 + 1)
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if bytes.len() > images::MAX_SOURCE {
        return Err("Clipboard image exceeds 25 MiB.".into());
    }
    Ok((status.success() && !bytes.is_empty()).then_some(bytes))
}

fn transfer(cmd: &mut Command, image: &[u8]) -> io::Result<bool> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut reply = String::new();
    let result = (|| {
        BufReader::new(child.stdout.take().unwrap())
            .take(32)
            .read_line(&mut reply)?;
        match reply.as_str() {
            "PASS\n" => Ok(false),
            "READY\n" => {
                input.write_all(image)?;
                Ok(true)
            }
            _ => Err(io::Error::other(
                "Destination did not confirm the image target. Check the installed runtime.",
            )),
        }
    })();
    drop(input);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let pasted = result?;
    if !status.success() {
        return Err(io::Error::other(
            "Image paste was not confirmed. Check the draft before retrying.",
        ));
    }
    Ok(pasted)
}

/// The terminal relay forwards Ctrl+V only on an explicit pass (exit 1).
pub fn paste(opts: Paste) -> Result<bool, String> {
    login(&opts.host, &opts.socket)?;
    if !marker_ok(&opts.marker) {
        return Err("Invalid login identifier".into());
    }
    let Some(image) = clipboard()? else {
        return Ok(false);
    };
    let data = images::compact(&image)?;
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=8",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
    ]);
    if opts.tailcat {
        cmd.args([
            "-o",
            &format!("ProxyCommand=mosh-tailcat proxy {}", quote(&opts.host)),
        ]);
    }
    let mut remote = format!(
        r#"export PATH="$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin"; exec "$HOME/.local/state/rc-troll/bin/rc-troll" receive-image {} {}"#,
        opts.marker,
        data.len()
    );
    if !opts.socket.is_empty() {
        remote.push_str(&format!(" --socket {}", quote(&opts.socket)));
    }
    cmd.args([&opts.host, &remote]);
    transfer(&mut cmd, &data).map_err(|e| e.to_string())
}
pub fn receive(opts: Receive) -> Result<(), String> {
    use rc_troll_tmux::paste::{insert, target};
    if !marker_ok(&opts.marker) || !(1..=images::MAX_BYTES).contains(&opts.size) {
        return Err("Invalid paste request".into());
    }
    let before = target(&opts.socket, &opts.marker).map_err(|e| e.to_string())?;
    println!("{}", if before.is_some() { "READY" } else { "PASS" });
    io::stdout().flush().map_err(|e| e.to_string())?;
    let Some(before) = before else { return Ok(()) };
    let mut bytes = vec![0; opts.size];
    io::stdin()
        .read_exact(&mut bytes)
        .map_err(|_| "Incomplete image")?;
    let file = images::Attachment::checked(bytes)?.stage()?;
    insert(&opts.socket, &opts.marker, &before, file.path()).map_err(|e| e.to_string())?;
    file.into_temp_path().keep().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_requires_an_exact_ready_frame() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo PASS; test -z \"$(cat)\""]);
        assert!(!transfer(&mut command, b"never").unwrap());
        let mut command = Command::new("sh");
        command.args(["-c", "echo READY; test \"$(cat)\" = payload"]);
        assert!(transfer(&mut command, b"payload").unwrap());
        for response in ["echo banner", "echo READY; exit 1", "exit 0"] {
            assert!(transfer(Command::new("sh").args(["-c", response]), b"payload").is_err());
        }
        assert!(login("-oBadOption", "").is_err());
        assert!(login("one", "/a\nb").is_err());
        assert!(!marker_ok("any-login"));
    }
}
