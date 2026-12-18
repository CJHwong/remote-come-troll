//! Child processes with a deadline. A probe never hangs its caller.
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// A usage report is a few kilobytes. The cap stops a runaway tool from
/// filling memory.
const MAX_OUTPUT: u64 = 1 << 20;

/// Kills the child's process group when dropped, so a helper the tool started
/// cannot outlive the probe.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let group = self.0.id() as libc::pid_t;
        // SAFETY: kill only sends a signal. The negative pid names the group
        // that spawn() created with process_group(0).
        unsafe { libc::kill(-group, libc::SIGKILL) };
        // Drop cannot return an error, and the group is already dead. This
        // wait only reaps the zombie.
        let _ = self.0.wait();
    }
}

fn spawn(command: &mut Command, stdin: Stdio) -> Result<Guard, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(Guard)
        .map_err(|e| format!("start {program}: {e}"))
}

fn wait_for<T>(rx: &Receiver<T>, deadline: Instant, what: &str) -> Result<T, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(left).map_err(|e| match e {
        RecvTimeoutError::Timeout => format!("{what} timed out"),
        RecvTimeoutError::Disconnected => format!("{what} stopped without output"),
    })
}

/// Runs a command with no input and returns its standard output.
pub(crate) fn output(mut command: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = spawn(&mut command, Stdio::null())?;
    let stdout = child.0.stdout.take().ok_or("no stdout pipe")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let result = stdout
            .take(MAX_OUTPUT)
            .read_to_end(&mut buffer)
            .map(|_| buffer);
        // The receiver is gone only after a timeout, when nobody wants the output.
        let _ = tx.send(result.map_err(|e| e.to_string()));
    });
    wait_for(&rx, Instant::now() + timeout, &program)?
}

/// A line-oriented conversation with a child, such as a JSON-RPC server.
pub(crate) struct Lines {
    stdin: ChildStdin,
    lines: Receiver<Result<String, String>>,
    deadline: Instant,
    program: String,
    _child: Guard,
}

impl Lines {
    pub(crate) fn start(mut command: Command, timeout: Duration) -> Result<Lines, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = spawn(&mut command, Stdio::piped())?;
        let stdin = child.0.stdin.take().ok_or("no stdin pipe")?;
        let stdout = child.0.stdout.take().ok_or("no stdout pipe")?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let failed = line.is_err();
                if tx.send(line.map_err(|e| e.to_string())).is_err() || failed {
                    return;
                }
            }
        });
        Ok(Lines {
            stdin,
            lines,
            deadline: Instant::now() + timeout,
            program,
            _child: child,
        })
    }

    pub(crate) fn send(&mut self, line: &str) -> Result<(), String> {
        writeln!(self.stdin, "{line}")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("write to {}: {e}", self.program))
    }

    pub(crate) fn next(&self) -> Result<String, String> {
        wait_for(&self.lines, self.deadline, &self.program)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn output_returns_stdout() {
        let out = output(
            shell("printf hello; printf ignored >&2"),
            Duration::from_secs(5),
        );
        assert_eq!(out, Ok(b"hello".to_vec()));
    }

    #[test]
    fn output_stops_a_hung_child_and_its_helpers() {
        let started = Instant::now();
        let out = output(shell("sleep 30 & sleep 30"), Duration::from_millis(300));
        assert_eq!(out, Err("/bin/sh timed out".into()));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn lines_answer_in_order_and_time_out() {
        let mut lines = Lines::start(
            shell("read a; echo got-$a; sleep 30"),
            Duration::from_millis(500),
        )
        .unwrap();
        lines.send("one").unwrap();
        assert_eq!(lines.next(), Ok("got-one".into()));
        assert_eq!(lines.next(), Err("/bin/sh timed out".into()));
    }
}
