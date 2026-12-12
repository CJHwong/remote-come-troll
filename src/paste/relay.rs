//! Local interactive PTY. Never interpret bytes from the remote terminal as
//! clipboard requests. Keep draining its output while an image is transferring.
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    flag,
};
use std::{
    fs::File,
    io::{self, IsTerminal, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct Keys {
    inside: bool,
    tail: Vec<u8>,
}
impl Keys {
    fn paste(&mut self, bytes: &[u8]) -> bool {
        if !self.inside && matches!(bytes, b"\x16" | b"\x1b[118;5u" | b"\x1b[27;5;118~") {
            self.tail.clear();
            return true;
        }
        // Bracketed paste delimiters may cross arbitrary read boundaries.
        self.tail.extend_from_slice(bytes);
        for word in self.tail.windows(6) {
            match word {
                b"\x1b[200~" => self.inside = true,
                b"\x1b[201~" => self.inside = false,
                _ => {}
            }
        }
        self.tail.drain(..self.tail.len().saturating_sub(5));
        false
    }
}
fn check(code: libc::c_int) -> io::Result<()> {
    if code == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn size() -> io::Result<libc::winsize> {
    // SAFETY: ioctl writes a winsize on success to this live, aligned value.
    unsafe {
        let mut dimensions: libc::winsize = std::mem::zeroed();
        check(libc::ioctl(0, libc::TIOCGWINSZ, &mut dimensions))?;
        Ok(dimensions)
    }
}
struct RawMode(libc::termios);
impl RawMode {
    fn enter() -> io::Result<Self> {
        // SAFETY: fd 0 is the local tty and all termios pointers stay valid.
        unsafe {
            let mut saved = std::mem::zeroed();
            check(libc::tcgetattr(0, &mut saved))?;
            let mut raw = saved;
            libc::cfmakeraw(&mut raw);
            check(libc::tcsetattr(0, libc::TCSANOW, &raw))?;
            Ok(Self(saved))
        }
    }
}
impl Drop for RawMode {
    fn drop(&mut self) {
        // SAFETY: restore the same tty from its saved termios.
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}

fn terminal(cmd: &mut Command) -> io::Result<(Child, File)> {
    let mut dimensions = size()?;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes two distinct descriptors on success. Each
    // returned descriptor is owned by exactly one File.
    let (master, slave) = unsafe {
        check(libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dimensions,
        ))?;
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    // SAFETY: master is open. Keep it out of the transport and paste worker.
    check(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    cmd.stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: The child only establishes a new session and claims its own
    // slave terminal (already duplicated to fd 0) before exec.
    unsafe {
        cmd.pre_exec(|| {
            check(libc::setsid())?;
            check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))
        });
    }
    let child = cmd.spawn()?;
    // Command retains the slave descriptors. Closing them is necessary for EOF.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok((child, master))
}

struct Upload {
    child: Child,
    key: Vec<u8>,
    started: Instant,
}
impl Drop for Upload {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // SAFETY: The monitored worker is the leader of its own process
            // group. Terminate that group, including its SSH child, on timeout.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}
fn pump(
    master: &mut File,
    child: &mut Child,
    worker: &mut Command,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut keys = Keys::default();
    let mut pending: Option<Upload> = None;
    let mut buffer = [0u8; 16384];
    let mut screen = io::stdout().lock();
    let mut keyboard = io::stdin().lock();
    let mut last = size()?;
    while !stop.load(Ordering::Relaxed) {
        if let Some(job) = &mut pending {
            let status = job.child.try_wait()?;
            if status.is_some() || job.started.elapsed() > Duration::from_secs(30) {
                match status.and_then(|s| s.code()) {
                    Some(0) => {}
                    Some(1) => master.write_all(&job.key)?,
                    _ => {
                        screen.write_all(b"\x07\r\nImage paste failed. Check the agent draft before retrying.\r\n")?;
                        screen.flush()?;
                    }
                }
                pending = None;
            }
        }
        let mut fds = [
            libc::pollfd {
                fd: master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if pending.is_some() { -1 } else { 0 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: poll receives exactly the two initialized entries above.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 40) };
        if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        check(ready)?;
        if fds[0].revents != 0 {
            match master.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    screen.write_all(&buffer[..n])?;
                    screen.flush()?;
                }
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => return Err(e),
            }
        } else if child.try_wait()?.is_some() {
            break;
        }
        if fds[1].revents != 0 {
            let n = keyboard.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            let bytes = &buffer[..n];
            if keys.paste(bytes) {
                let child = worker
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                pending = Some(Upload {
                    child,
                    key: bytes.to_vec(),
                    started: Instant::now(),
                });
            } else {
                master.write_all(bytes)?;
            }
        }
        let next = size()?;
        if (next.ws_row, next.ws_col) != (last.ws_row, last.ws_col) {
            // SAFETY: master is open and next is a live winsize.
            check(unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &next) })?;
            last = next;
        }
    }
    Ok(())
}

pub(super) fn run(cmd: &mut Command, worker: &mut Command) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("Attach requires an interactive terminal."));
    }
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        flag::register(signal, stop.clone())?;
    }
    let (mut child, mut master) = terminal(cmd)?;
    let result = RawMode::enter().and_then(|_raw| pump(&mut master, &mut child, worker, &stop));
    drop(master);
    if result.is_err() || stop.load(Ordering::Relaxed) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if status.code() == Some(69) {
        // The configured Mosh launcher signals that no session was created.
        // The parent shell may now fall back to its original SSH route.
        std::process::exit(69);
    }
    if !status.success() {
        return Err(io::Error::other(format!(
            "Terminal connection ended with {status}"
        )));
    }
    Ok(())
}

#[test]
fn only_local_ctrl_v_outside_bracketed_paste_triggers() {
    let mut k = Keys::default();
    for b in b"\x1b[200~a\x16b\x1b[201~" {
        assert!(!k.paste(&[*b]))
    }
    for key in [b"\x16".as_slice(), b"\x1b[118;5u", b"\x1b[27;5;118~"] {
        assert!(k.paste(key))
    }
    assert!(!k.paste(b"hello\x16world"));
}
