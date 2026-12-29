//! A route owns one helper process. A control socket wakes its watchdog or retry immediately on quit.
#[path = "remote_cache.rs"]
mod cache;
use cache::{Cache, FRAME_LIMIT, Update, invalid, valid_host};
#[cfg(test)]
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct Streams {
    tasks: Vec<(UnixStream, JoinHandle<()>)>,
}
type Notify = dyn Fn(&str, &str) + Send + Sync;
impl Streams {
    pub fn start(
        routes: &crate::Routes,
        local: &str,
        root: &Path,
        update: impl Fn(&str, &str) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mut streams = Self { tasks: vec![] };
        let update: Arc<Notify> = Arc::new(update);
        for (host, route) in routes {
            let command = route.events.clone();
            if command.is_empty() {
                continue;
            }
            if host == local || !valid_host(host) {
                continue;
            }
            let host = host.clone();
            let (stop, control) = UnixStream::pair()?;
            let cache_root = root.to_owned();
            let notify = update.clone();
            notify(&host, "catching up");
            let worker = thread::Builder::new()
                .name(format!("rc-troll-stream-{host}"))
                .spawn(move || {
                    let mut retry = 1;
                    while !cancelled(&control, Duration::ZERO) {
                        let mut got_status = false;
                        let result = Cache::open(&host, &cache_root).and_then(|mut cache| {
                            attempt(
                                &command,
                                &control,
                                &mut cache,
                                Duration::from_secs(20),
                                |state| {
                                    if state == "connected" {
                                        got_status = true;
                                    }
                                    notify(&host, state);
                                },
                            )
                        });
                        if cancelled(&control, Duration::ZERO) {
                            break;
                        }
                        if let Err(e) = result {
                            eprintln!("Stream {host}: {e}");
                        }
                        notify(&host, "offline");
                        if got_status {
                            retry = 1;
                        }
                        if cancelled(&control, Duration::from_secs(retry)) {
                            break;
                        }
                        retry = (retry * 2).min(30);
                        notify(&host, "catching up");
                    }
                })?;
            streams.tasks.push((stop, worker));
        }
        Ok(streams)
    }
}
impl Drop for Streams {
    fn drop(&mut self) {
        for (stop, _) in &self.tasks {
            let _ = stop.shutdown(Shutdown::Both);
        }
        for (_, worker) in self.tasks.drain(..) {
            if worker.join().is_err() {
                eprintln!("Remote stream worker panicked");
            }
        }
    }
}

fn pollfd(fd: RawFd, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}
fn wait(fds: &mut [libc::pollfd], timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let millis = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(i32::MAX as u128) as i32;
        // SAFETY: poll reads the contiguous slice and writes revents into it on return.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, millis) } >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}
fn cancelled(socket: &UnixStream, timeout: Duration) -> bool {
    let mut fds = [pollfd(socket.as_raw_fd(), libc::POLLIN)];
    wait(&mut fds, timeout).is_err() || fds[0].revents != 0
}

struct Helper(Child);
impl Drop for Helper {
    fn drop(&mut self) {
        let group = -(self.0.id() as i32);
        // SAFETY: The helper leads this process group; SIGTERM targets only its descendants.
        unsafe { libc::kill(group, libc::SIGTERM) };
        let until = Instant::now() + Duration::from_millis(250);
        while Instant::now() < until {
            if !matches!(self.0.try_wait(), Ok(None)) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: The group ID is still the helper's process group; SIGKILL ends any survivor.
        unsafe { libc::kill(group, libc::SIGKILL) };
        if let Err(err) = self.0.wait() {
            eprintln!("Could not reap remote stream helper: {err}");
        }
    }
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fd belongs to the live socket; F_GETFL reads its flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: The descriptor is still valid and F_SETFL applies the new flags.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn attempt(
    command: &[String],
    control: &UnixStream,
    cache: &mut Cache,
    watchdog: Duration,
    mut notify: impl FnMut(&str),
) -> io::Result<()> {
    let request = cache.request()?;
    let mut helper = Helper(
        Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()?,
    );
    let mut input = helper.0.stdin.take();
    let mut output = helper
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stream output"))?;
    nonblocking(output.as_raw_fd())?;
    if let Some(pipe) = &input {
        nonblocking(pipe.as_raw_fd())?;
    }
    let mut sent = 0;
    let mut pending = Vec::new();
    let mut buf = [0u8; 65536];
    let mut deadline = Instant::now() + watchdog;
    let mut caught_up = false;
    loop {
        let mut fds = [
            pollfd(control.as_raw_fd(), libc::POLLIN),
            pollfd(output.as_raw_fd(), libc::POLLIN),
            pollfd(input.as_ref().map_or(-1, AsRawFd::as_raw_fd), libc::POLLOUT),
        ];
        wait(&mut fds, deadline.saturating_duration_since(Instant::now()))?;
        if fds[0].revents != 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "remote stream timed out",
            ));
        }
        if fds[2].revents != 0
            && let Some(pipe) = &mut input
        {
            match pipe.write(&request[sent..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "remote helper closed its input",
                    ));
                }
                Ok(size) => sent += size,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
            }
            if sent == request.len() {
                input = None;
            }
        }
        if fds[1].revents == 0 {
            continue;
        }
        let n = match output.read(&mut buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "remote stream closed",
                ));
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        };
        for part in buf[..n].split_inclusive(|c| *c == b'\n') {
            pending.extend_from_slice(part);
            let complete = pending.last() == Some(&b'\n');
            if pending.len() - usize::from(complete) > FRAME_LIMIT {
                return Err(invalid("remote stream frame exceeds 1 MiB"));
            }
            if !complete {
                continue;
            }
            let update = cache.accept(&pending)?;
            pending.clear();
            deadline = Instant::now() + watchdog;
            if update == Update::Status {
                caught_up = true;
            }
            if update != Update::None {
                notify(if caught_up {
                    "connected"
                } else {
                    "catching up"
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> io::Result<Self> {
            // Parallel tests can observe the same clock tick.
            static INSTANCE: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            let serial = INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "rc-troll-stream-test-{}-{stamp}-{serial}",
                std::process::id()
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).expect("remove stream test directory");
        }
    }
    #[test]
    fn verifies_identity_and_boundaries_before_writing() -> io::Result<()> {
        let temp = Fixture::new()?;
        let mut cache = Cache::open("host", &temp.0)?;
        let log = "host-2026-01-02.jsonl";
        let directory = temp.0.join("host/hosts");
        let chunk = |name: &str, offset: u64, data: &[u8]| {
            json!({"type":"chunk","file":name,"offset":offset,"content":STANDARD.encode(data)})
                .to_string()
        };
        assert!(cache.accept(chunk(log, 0, b"{}\n").as_bytes()).is_err());
        assert!(
            cache
                .accept(br#"{"type":"hello","protocol":1,"host":"other"}"#)
                .is_err()
        );
        cache.accept(br#"{"type":"hello","protocol":1,"host":"host"}"#)?;
        assert!(
            cache
                .accept(br#"{"type":"hello","protocol":1,"host":"host"}"#)
                .is_err()
        );
        assert!(
            cache
                .accept(chunk("../outside", 0, b"{}\n").as_bytes())
                .is_err()
        );
        assert!(cache.accept(chunk(log, 0, b"partial").as_bytes()).is_err());
        assert_eq!(
            cache.accept(chunk(log, 0, b"{}\n").as_bytes())?,
            Update::Events
        );
        assert!(
            cache
                .accept(chunk(log, 1, b"changed\n").as_bytes())
                .is_err()
        );
        fs::OpenOptions::new()
            .append(true)
            .open(directory.join(log))?
            .write_all(b"partial")?;
        let request: serde_json::Value = serde_json::from_slice(&cache.request()?)?;
        assert_eq!(fs::read(directory.join(log))?, b"{}\n");
        assert_eq!(
            request["offsets"][log],
            json!({"offset":3,"tail":Sha256::digest(b"{}\n").iter().map(|b| format!("{b:02x}")).collect::<String>()})
        );
        let link = "host-2026-01-03.jsonl";
        symlink(directory.join(log), directory.join(link))?;
        assert!(cache.accept(chunk(link, 3, b"write\n").as_bytes()).is_err());
        assert!(cache.request().is_err());
        assert_eq!(fs::read(directory.join(log))?, b"{}\n");
        Ok(())
    }

    #[test]
    fn a_shorter_status_replaces_the_whole_file_and_leaves_no_temporary_file() -> io::Result<()> {
        let temp = Fixture::new()?;
        let mut cache = Cache::open("host", &temp.0)?;
        cache.accept(br#"{"type":"hello","protocol":1,"host":"host"}"#)?;
        for (time, title) in [(1, "a long session title"), (2, "short")] {
            let frame =
                json!({"type":"status","time":time,"alive":{"one":true},"titles":{"one":title}});
            assert_eq!(cache.accept(frame.to_string().as_bytes())?, Update::Status);
            let read = |name: &str| -> io::Result<serde_json::Value> {
                Ok(serde_json::from_slice(&fs::read(
                    temp.0.join("host/hosts").join(name),
                )?)?)
            };
            assert_eq!(read("titles.json")?, json!({"one":title}));
            assert_eq!(
                read("alive.json")?,
                json!({"time":time,"alive":{"one":true}})
            );
        }
        assert_eq!(fs::read_dir(temp.0.join("host/hosts"))?.count(), 2);
        Ok(())
    }

    #[test]
    fn progress_extends_watchdog_then_silence_reaps_uncooperative_helper() -> io::Result<()> {
        let temp = Fixture::new()?;
        let mut cache = Cache::open("test", &temp.0)?;
        let pidfile = temp.0.join("pid");
        let script = r#"trap '' TERM
printf '%s' "$$" > "$1"
read -r request
printf '%s\n' '{"type":"hello","protocol":1,"host":"test"}'
for n in 1 2 3 4 5 6 7 8; do
    printf '%s\n' '{"type":"progress","time":1}'
    sleep .1
done
printf '%s\n' '{"type":"status","time":1,"alive":{}}'
sleep 60"#;
        let command = vec![
            "/bin/sh".into(),
            "-c".into(),
            script.into(),
            "helper".into(),
            pidfile.to_string_lossy().into_owned(),
        ];
        let (_stop, control) = UnixStream::pair()?;
        let mut updates = vec![];
        let result = attempt(
            &command,
            &control,
            &mut cache,
            Duration::from_millis(600),
            |s| updates.push(s.to_owned()),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(updates, ["connected"]);
        let pid = fs::read_to_string(pidfile)?
            .parse::<i32>()
            .map_err(io::Error::other)?;
        // SAFETY: The PID came from the fixture helper; signal 0 only probes it.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        Ok(())
    }

    #[test]
    fn helper_reconnects_and_resumes_after_exit_without_replaying_events() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let source = fixture.0.join("source");
        let cache = fixture.0.join("cache");
        fs::create_dir_all(source.join("hosts"))?;
        let date = Command::new("date").arg("+%Y-%m-%d").output()?;
        let name = format!(
            "fixture-{}.jsonl",
            String::from_utf8_lossy(&date.stdout).trim()
        );
        let log = source.join("hosts").join(&name);
        let first = b"{\"session\":\"sample\",\"ts\":10,\"event\":\"SessionStart\"}\n";
        let second = b"{\"session\":\"sample\",\"ts\":11,\"event\":\"Stop\"}\n";
        fs::write(&log, first)?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let helper = if let Some(binary) = std::env::var_os("RC_TROLL_TEST_BINARY") {
            PathBuf::from(binary)
        } else {
            let build = Command::new("cargo")
                .current_dir(&root)
                .args([
                    "build",
                    "--locked",
                    "--bin",
                    "rc-troll",
                    "--target-dir",
                    "target",
                ])
                .status()?;
            assert!(build.success());
            root.join("target/debug/rc-troll")
        };
        let pidfile = fixture.0.join("pid");
        let command = json!([
            "/bin/sh",
            "-c",
            "printf '%s' \"$$\" > \"$1\"; shift; exec \"$@\"",
            "helper",
            pidfile,
            helper,
            "stream",
            "--directory",
            source,
            "--host",
            "fixture",
            "--interval",
            "0.1",
            "--heartbeat",
            "0.2"
        ]);
        let routes: crate::Routes = serde_json::from_value(json!({"fixture":{"events":command}}))?;
        let (tx, rx) = mpsc::channel();
        let streams = Streams::start(&routes, "local", &cache, move |_, state| {
            let _ = tx.send(state.to_string());
        })?;
        let wait_for = |state: &str| -> io::Result<()> {
            let until = Instant::now() + Duration::from_secs(15);
            loop {
                let value = rx
                    .recv_timeout(until.saturating_duration_since(Instant::now()))
                    .map_err(io::Error::other)?;
                if value == state {
                    return Ok(());
                }
            }
        };
        wait_for("connected")?;
        let cached = cache.join("fixture/hosts").join(name);
        assert_eq!(fs::read(&cached)?, first);
        let pid = fs::read_to_string(&pidfile)?
            .parse::<i32>()
            .map_err(io::Error::other)?;
        // SAFETY: The fixture records the PID of the helper it starts; SIGTERM targets it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        wait_for("offline")?;
        fs::OpenOptions::new()
            .append(true)
            .open(&log)?
            .write_all(second)?;
        wait_for("connected")?;
        assert_eq!(fs::read(&cached)?, [&first[..], &second[..]].concat());
        let second_pid = fs::read_to_string(&pidfile)?
            .parse::<i32>()
            .map_err(io::Error::other)?;
        assert_ne!(pid, second_pid);
        drop(streams);
        // SAFETY: The second helper PID came from the fixture; signal 0 only probes it.
        assert_eq!(unsafe { libc::kill(second_pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        Ok(())
    }
}
