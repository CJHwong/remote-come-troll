// All subprocesses spawned for one navigation request share a deadline.
use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) struct Runner(Instant);

impl Runner {
    pub(super) fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(10))
    }

    pub(super) fn run(&self, program: &str, args: &[String]) -> Result<String, String> {
        let remaining = self
            .0
            .checked_duration_since(Instant::now())
            .ok_or("command timed out")?;
        let child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let group = child.id() as i32;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let output = rx
            .recv_timeout(remaining)
            .map_err(|_| {
                // The new process group also contains ssh helpers which can hold the pipes open.
                unsafe extern "C" {
                    fn kill(pid: i32, sig: i32) -> i32;
                }
                // SAFETY: The child leads its own process group; signal 9 targets that group.
                unsafe {
                    kill(-group, 9);
                }
                "command timed out"
            })?
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(120)
                .collect());
        }
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    }
}

pub(super) fn shell_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

pub(super) fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

pub(super) fn executable_is(arg: &str, file: &str) -> bool {
    std::path::Path::new(arg)
        .file_name()
        .is_some_and(|name| name == file)
}
