//! Run argv locally or through the configured SSH destination. User text travels on stdin.
use std::{
    collections::{HashSet, hash_map::DefaultHasher},
    env,
    ffi::OsString,
    hash::{Hash, Hasher},
    path::PathBuf,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

/// A subprocess that writes more than this is misbehaving. The run fails
/// rather than hand a cut stream to a caller that parses it as complete.
const MAX_OUTPUT: usize = 16 * 1024 * 1024;

async fn read_limited<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    reader
        .take(MAX_OUTPUT as u64 + 1)
        .read_to_end(&mut data)
        .await?;
    if data.len() > MAX_OUTPUT {
        return Err(std::io::Error::other("returned too much output"));
    }
    Ok(data)
}

#[derive(Clone, Debug)]
pub enum Host {
    Local,
    Remote {
        name: String,
        target: String,
        control: String,
    },
}

pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

pub fn remote_path_expr(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(tail) => format!("\"$HOME\"/{}", quote(tail)),
        None if path == "~" => "\"$HOME\"".to_owned(),
        None => quote(path),
    }
}

/// The directories a launchd app and noninteractive SSH often omit.
pub fn local_path() -> OsString {
    let home = env::var_os("HOME").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = env::var_os("PATH")
        .map(|p| env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = home {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".local/share/mise/shims"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let mut seen = HashSet::new();
    dirs.retain(|p| seen.insert(p.clone()));
    env::join_paths(dirs).unwrap_or_default()
}

fn localize(cmd: &mut Command) {
    cmd.env("PATH", local_path());
    if env::var_os("LANG").is_none() {
        cmd.env("LANG", "en_US.UTF-8");
    }
}

/// Resolve a tool without depending on the launcher's PATH.
pub fn local_program(name: &str) -> Option<PathBuf> {
    use std::{os::unix::fs::PermissionsExt, path::Path};
    let file = |path: &PathBuf| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let home = env::var_os("HOME").map(PathBuf::from);
    if name.contains('/') {
        let path = name
            .strip_prefix("~/")
            .and_then(|s| home.as_ref().map(|p| p.join(s)))
            .unwrap_or_else(|| PathBuf::from(name));
        return file(&path).then_some(path);
    }
    let dirs: Vec<PathBuf> = if is_tool(name) {
        env::split_paths(&local_path()).collect()
    } else {
        env::var_os("PATH")
            .map(|p| env::split_paths(&p).collect())
            .unwrap_or_default()
    };
    dirs.into_iter().map(|p| p.join(Path::new(name))).find(file)
}

/// A tool that may live outside the plain search path of an app or an ssh command.
fn is_tool(name: &str) -> bool {
    name == "tmux" || rc_troll_agents::all().any(|agent| agent.program() == name)
}

pub fn remote_program(name: &str) -> String {
    if is_tool(name) {
        format!(
            "env PATH=\"$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin\" LANG=\"${{LANG:-en_US.UTF-8}}\" {}",
            quote(name)
        )
    } else {
        remote_path_expr(name)
    }
}

impl Host {
    pub fn local() -> Self {
        Self::Local
    }

    pub fn remote(name: &str, target: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        target.hash(&mut hasher);
        let control = format!(
            "ControlPath=/tmp/rc-troll-ssh-{}-{:016x}.sock",
            std::process::id(),
            hasher.finish()
        );
        Self::Remote {
            name: name.into(),
            target: target.into(),
            control,
        }
    }

    fn ssh(&self, command: &str) -> Command {
        let Self::Remote {
            target, control, ..
        } = self
        else {
            unreachable!()
        };
        let mut ssh = Command::new("ssh");
        ssh.args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ControlMaster=auto",
            "-o",
            control,
            "-o",
            "ControlPersist=60",
            "--",
            target,
            command,
        ]);
        ssh
    }

    pub async fn run(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        seconds: u64,
    ) -> Result<Output, String> {
        let Some((program, rest)) = args.split_first() else {
            return Err("empty command".into());
        };
        let cmd = match self {
            Self::Local => {
                let binary =
                    local_program(program).unwrap_or_else(|| std::path::PathBuf::from(program));
                let mut cmd = Command::new(binary);
                localize(&mut cmd);
                cmd.args(rest);
                cmd
            }
            Self::Remote { .. } => {
                let argv = std::iter::once(remote_program(program))
                    .chain(rest.iter().map(|s| quote(s)))
                    .collect::<Vec<_>>();
                self.ssh(&argv.join(" "))
            }
        };
        self.execute(cmd, input, seconds, program).await
    }

    /// For trusted scripts. Quote dynamic paths and send payloads via stdin.
    pub async fn raw(
        &self,
        script: &str,
        input: Option<&[u8]>,
        seconds: u64,
    ) -> Result<Output, String> {
        let cmd = match self {
            Self::Local => {
                let mut cmd = Command::new("/bin/sh");
                localize(&mut cmd);
                cmd.args(["-c", script]);
                cmd
            }
            Self::Remote { .. } => self.ssh(script),
        };
        self.execute(cmd, input, seconds, "shell").await
    }

    async fn execute(
        &self,
        mut cmd: Command,
        input: Option<&[u8]>,
        seconds: u64,
        program: &str,
    ) -> Result<Output, String> {
        cmd.kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start {program}: {e}"))?;
        let pipe = child.stdin.take();
        let mut stdout = child.stdout.take().ok_or("missing stdout")?;
        let mut stderr = child.stderr.take().ok_or("missing stderr")?;
        let writes = async {
            if let (Some(mut writer), Some(bytes)) = (pipe, input) {
                writer.write_all(bytes).await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let reads = async move {
            // The first stream over the cap ends the run at once. Waiting for
            // the other stream would hang while the child blocks on a full pipe.
            let both = tokio::try_join!(read_limited(&mut stdout), read_limited(&mut stderr));
            // Close both pipes before waiting: a process still writing after
            // the cap sees EPIPE instead of blocking the wait.
            drop(stdout);
            drop(stderr);
            both
        };
        let work = async {
            let ((out, err), ()) = tokio::try_join!(reads, writes)?;
            let status = child.wait().await?;
            Ok::<Output, std::io::Error>(Output {
                status,
                stdout: out,
                stderr: err,
            })
        };
        let target = match self {
            Self::Local => program,
            Self::Remote { name, .. } => name,
        };
        timeout(Duration::from_secs(seconds), work)
            .await
            .map_err(|_| format!("{target} did not answer in time"))?
            .map_err(|e| format!("{target}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{Host, MAX_OUTPUT};

    #[tokio::test]
    async fn output_over_the_cap_fails_the_run() {
        let over = format!("head -c {} /dev/zero", MAX_OUTPUT + 1);
        let error = Host::Local
            .run(&["sh", "-c", &over], None, 30)
            .await
            .unwrap_err();
        assert!(error.contains("too much output"), "{error}");
        let error = Host::Local.raw(&over, None, 30).await.unwrap_err();
        assert!(error.contains("too much output"), "{error}");
        // A child that keeps writing past the cap blocks on a full pipe. The
        // run must fail at the cap, not wait for the deadline.
        let started = std::time::Instant::now();
        let error = Host::Local
            .run(&["sh", "-c", "head -c 17000000 /dev/zero"], None, 30)
            .await
            .unwrap_err();
        assert!(error.contains("too much output"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let exact = format!("head -c {MAX_OUTPUT} /dev/zero");
        let output = Host::Local
            .run(&["sh", "-c", &exact], None, 30)
            .await
            .unwrap();
        assert_eq!(output.stdout.len(), MAX_OUTPUT);
        let small = Host::Local
            .run(&["sh", "-c", "head -c 100 /dev/zero"], None, 30)
            .await
            .unwrap();
        assert_eq!(small.stdout.len(), 100);
    }
}
