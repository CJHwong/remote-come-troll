//! Version 1 of the SSH event stream. Send only complete records from this host.
//! A reconnect proves the receiver has the same prefix before any bytes are sent.
mod titles;
use crate::discovery::retention::cutoff;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CHUNK: usize = 65536;
const MAX_REQUEST: u64 = 1024 * 1024;
#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    directory: Option<PathBuf>,
    #[arg(long)]
    host: Option<String>,
    #[arg(long, default_value_t = 0.5)]
    interval: f64,
    #[arg(long, default_value_t = 5.0)]
    heartbeat: f64,
}

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn emit(frame: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{frame}")?;
    out.flush()
}
fn valid_name(name: &str, host: &str) -> bool {
    let Some(s) = name
        .strip_prefix(host)
        .and_then(|s| s.strip_suffix(".jsonl"))
    else {
        return false;
    };
    s.len() == 11
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 0 | 5 | 8) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}
struct Request {
    offsets: BTreeMap<String, (u64, String)>,
    progress: bool,
    windowed: bool,
}
fn request(input: impl Read, host: &str) -> io::Result<Request> {
    let mut line = Vec::new();
    BufReader::new(input.take(MAX_REQUEST + 1)).read_until(b'\n', &mut line)?;
    if line.len() as u64 > MAX_REQUEST || line.last() != Some(&b'\n') {
        return Err(invalid("request must be a complete JSON line below 1 MiB"));
    }
    let v: Value =
        serde_json::from_slice(&line).map_err(|_| invalid("request contains invalid JSON"))?;
    if v["protocol"].as_u64() != Some(1) {
        return Err(invalid("unsupported protocol"));
    }
    let mut offsets = BTreeMap::new();
    if let Some(raw) = v.get("offsets") {
        for (name, cursor) in raw
            .as_object()
            .ok_or(invalid("offsets must be an object"))?
        {
            if !valid_name(name, host) {
                return Err(invalid("request contains a foreign or invalid filename"));
            }
            let offset = cursor["offset"]
                .as_u64()
                .ok_or(invalid("cursor offset must be a nonnegative integer"))?;
            let tail = cursor["tail"]
                .as_str()
                .filter(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
                .ok_or(invalid("cursor tail must be a SHA256 hex digest"))?;
            offsets.insert(name.clone(), (offset, tail.into()));
        }
    }
    let progress = v
        .get("progress")
        .unwrap_or(&Value::Bool(false))
        .as_bool()
        .ok_or(invalid("progress must be a boolean"))?;
    let windowed = !v["windowDays"].is_null();
    if windowed && v["windowDays"].as_u64() != Some(7) {
        return Err(invalid("unsupported history window"));
    }
    Ok(Request {
        offsets,
        progress,
        windowed,
    })
}

#[derive(Default)]
struct Session {
    ts: f64,
    pid: Option<u64>,
    start: Option<String>,
}
type Sessions = HashMap<String, Session>;

/// A crash or a full disk can leave a damaged line. The receiver still gets its bytes, and each
/// reader skips it. An error here would stop the stream until the day leaves the window.
fn remember(line: &[u8], sessions: &mut Sessions) {
    let Ok(row) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let (Some(id), Some(ts)) = (
        row["session"].as_str().filter(|s| !s.is_empty()),
        row["ts"].as_f64(),
    ) else {
        return;
    };
    let prior = sessions.get_mut(id);
    if prior.as_ref().is_some_and(|p| p.ts > ts) {
        return;
    }
    if row["agent_id"].as_str().is_some_and(|s| !s.is_empty()) {
        if let Some(p) = prior {
            p.ts = ts
        }
        return;
    }
    if prior.is_none() && row["event"] == "RunEnd" {
        return;
    }
    let entry = sessions.entry(id.into()).or_default();
    let pid = row["agent_pid"].as_u64().filter(|p| *p > 0).or(entry.pid);
    if pid != entry.pid || !row["agent_start"].is_null() {
        entry.start = row["agent_start"].as_str().map(normalize);
    }
    entry.ts = ts;
    entry.pid = pid;
}
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn status(
    sessions: &Sessions,
    titles: &mut titles::Titles,
    progress: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    progress()?;
    let ps = Command::new("/bin/ps")
        .args(["-axo", "pid=,stat=,lstart="])
        .env("LC_ALL", "C")
        .output()?;
    if !ps.status.success() {
        return Err(invalid("cannot read the process list"));
    }
    let mut processes = HashMap::new();
    for line in String::from_utf8_lossy(&ps.stdout).lines() {
        let mut fields = line.split_whitespace();
        if let (Some(pid), Some(state)) = (
            fields.next().and_then(|p| p.parse::<u64>().ok()),
            fields.next(),
        ) && !state.contains('Z')
        {
            processes.insert(pid, fields.collect::<Vec<_>>().join(" "));
        }
    }
    let alive = sessions
        .iter()
        .map(|(id, s)| {
            let live = s.pid.and_then(|p| processes.get(&p)).is_some_and(|start| {
                s.start
                    .as_ref()
                    .is_none_or(|expected| rc_troll_session::same_start(expected, start))
            });
            (id, live)
        })
        .collect::<BTreeMap<_, _>>();
    let names = titles.read(sessions, progress)?;
    emit(json!({"type":"status","time":now(),"alive":alive,"titles":names}))
}

fn digest(f: &File, offset: u64) -> io::Result<String> {
    let len = offset.min(4096);
    let mut bytes = [0; 4096];
    let tail = &mut bytes[..len as usize];
    f.read_exact_at(tail, offset - len)?;
    Ok(Sha256::digest(tail)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>())
}
fn open(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("source is not a regular file"));
    }
    Ok(file)
}
fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    // Coarse change times cannot distinguish rewrites within a second.
    a.ctime_nsec() != 0
        && a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.mode() == b.mode()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
#[derive(Default)]
struct Cursor {
    checked: Option<Metadata>,
    offset: u64,
    tail: String,
}
impl Cursor {
    fn send(
        &mut self,
        path: &Path,
        name: &str,
        resume: Option<(u64, String)>,
        sessions: &mut Sessions,
        progress: &mut impl FnMut() -> io::Result<()>,
        mut send: impl FnMut(Value) -> io::Result<()>,
    ) -> io::Result<()> {
        let stat = path.symlink_metadata()?;
        if self.checked.as_ref().is_some_and(|m| unchanged(m, &stat)) {
            return Ok(());
        }
        let file = open(path)?;
        let snapshot = file.metadata()?;
        if let Some(m) = &self.checked {
            if m.dev() != snapshot.dev() || m.ino() != snapshot.ino() {
                return Err(invalid("source file was replaced"));
            }
            if snapshot.len() < self.offset {
                return Err(invalid("source file was truncated or changed type"));
            }
            if digest(&file, self.offset)? != self.tail {
                return Err(invalid("source content changed before the cursor"));
            }
        }
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        if let Some((offset, tail)) = resume {
            if offset > snapshot.len() {
                return Err(invalid("source is shorter than the saved cursor"));
            }
            if offset > 0 {
                let mut last = [0];
                reader.get_ref().read_exact_at(&mut last, offset - 1)?;
                if last[0] != b'\n' {
                    return Err(invalid("cursor is not at a newline boundary"));
                }
            }
            if digest(reader.get_ref(), offset)? != tail {
                return Err(invalid("source does not match the saved cursor"));
            }
            while self.offset < offset {
                line.clear();
                (&mut reader)
                    .take(CHUNK as u64 + 1)
                    .read_until(b'\n', &mut line)?;
                if line.len() > CHUNK || line.last() != Some(&b'\n') {
                    return Err(invalid("source contains an invalid historical record"));
                }
                remember(&line, sessions);
                self.offset += line.len() as u64;
                progress()?;
            }
        }
        // Stop at the pre-read size. A concurrent append belongs to the next scan.
        reader.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = Vec::with_capacity(CHUNK);
        let mut next = self.offset;
        while next < snapshot.len() {
            line.clear();
            let limit = (snapshot.len() - next).min(CHUNK as u64 + 1);
            (&mut reader).take(limit).read_until(b'\n', &mut line)?;
            if line.len() > CHUNK {
                return Err(invalid("source record exceeds 64 KiB"));
            }
            if line.last() != Some(&b'\n') {
                break;
            }
            if chunk.len() + line.len() > CHUNK {
                self.flush(name, &chunk, &mut send)?;
                chunk.clear();
            }
            remember(&line, sessions);
            chunk.extend_from_slice(&line);
            next += line.len() as u64;
        }
        if !chunk.is_empty() {
            self.flush(name, &chunk, &mut send)?;
        }
        self.tail = digest(reader.get_ref(), self.offset)?;
        self.checked = Some(snapshot);
        Ok(())
    }
    fn flush(
        &mut self,
        name: &str,
        bytes: &[u8],
        send: &mut impl FnMut(Value) -> io::Result<()>,
    ) -> io::Result<()> {
        send(
            json!({"type":"chunk","file":name,"offset":self.offset,"content":STANDARD.encode(bytes)}),
        )?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
}
fn paths(directory: &Path, host: &str) -> io::Result<BTreeMap<String, PathBuf>> {
    let logs = directory.join("hosts");
    if directory.is_symlink() || logs.is_symlink() {
        return Err(invalid("source directory must not be a symbolic link"));
    }
    let mut files = BTreeMap::new();
    if !logs.try_exists()? {
        return Ok(files);
    }
    for entry in fs::read_dir(logs)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if valid_name(&name, host) {
            if entry.file_type()?.is_symlink() {
                return Err(invalid("source log must not be a symbolic link"));
            }
            files.insert(name, entry.path());
        }
    }
    Ok(files)
}
fn history(directory: &Path, host: &str, sessions: &mut Sessions) -> io::Result<()> {
    let Some(parent) = directory.parent() else {
        return Ok(());
    };
    let files = paths(&parent.join("agent-stat"), host)?;
    if let Some(path) = files.values().next_back() {
        let mut reader = BufReader::new(open(path)?);
        let mut line = Vec::new();
        loop {
            line.clear();
            (&mut reader)
                .take(CHUNK as u64 + 1)
                .read_until(b'\n', &mut line)?;
            if line.len() > CHUNK || line.last() != Some(&b'\n') {
                break;
            }
            remember(&line, sessions);
        }
    }
    Ok(())
}
/// The state folder that the stream serves when its caller names none.
pub fn state_directory(chosen: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(directory) = chosen {
        return Ok(directory);
    }
    let home = std::env::var_os("HOME").ok_or(invalid("missing HOME"))?;
    Ok(PathBuf::from(home).join(".local/state/rc-troll"))
}
fn stream(opts: Options) -> io::Result<()> {
    let interval =
        Duration::try_from_secs_f64(opts.interval).map_err(|_| invalid("invalid interval"))?;
    let heartbeat =
        Duration::try_from_secs_f64(opts.heartbeat).map_err(|_| invalid("invalid heartbeat"))?;
    let directory = state_directory(opts.directory)?;
    let host = opts.host.unwrap_or_else(|| crate::hostname(&directory));
    if host.is_empty() || host.contains('/') || interval.is_zero() || heartbeat.is_zero() {
        return Err(invalid(
            "host must be a name and intervals must be positive",
        ));
    }
    let mut req = request(io::stdin().lock(), &host)?;
    let mut sessions = Sessions::new();
    let mut cursors = BTreeMap::<String, Cursor>::new();
    let mut titles = titles::Titles::default();
    emit(json!({"type":"hello","protocol":1,"host":host}))?;
    let mut last = Instant::now();
    let mut progress = || {
        if req.progress && last.elapsed() >= heartbeat.min(Duration::from_secs(2)) {
            emit(json!({"type":"progress","time":now()}))?;
            last = Instant::now();
        }
        Ok(())
    };
    // Older sessions may have begun before the storage migration.
    let _ = history(&directory, &host, &mut sessions);
    let mut last_status: Option<Instant> = None;
    loop {
        let mut files = paths(&directory, &host)?;
        if req.windowed {
            let first = format!("{host}-{}.jsonl", cutoff()?);
            files.retain(|name, _| name >= &first);
            cursors.retain(|name, _| name >= &first);
            req.offsets.retain(|name, _| name >= &first);
        }
        if req
            .offsets
            .keys()
            .chain(cursors.keys())
            .any(|n| !files.contains_key(n))
        {
            return Err(invalid("a source log is missing"));
        }
        for (name, path) in files {
            cursors.entry(name.clone()).or_default().send(
                &path,
                &name,
                req.offsets.remove(&name),
                &mut sessions,
                &mut progress,
                emit,
            )?;
        }
        if last_status.is_none_or(|s| s.elapsed() >= heartbeat) {
            status(&sessions, &mut titles, &mut progress)?;
            last_status = Some(Instant::now());
        }
        std::thread::sleep(interval);
    }
}
pub fn run(opts: Options) -> Result<(), String> {
    match stream(opts) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => {
            let message = if e.kind() == io::ErrorKind::InvalidData {
                e.to_string()
            } else {
                "cannot read the source logs".into()
            };
            let _ = emit(json!({"type":"error","error":message}));
            Err(format!("stream: {message}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_calls_progress_per_record_and_append_during_send_waits_for_next_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        let line = b"{\"session\":\"parent\",\"ts\":10}\n";
        fs::write(&path, line.repeat(4)).unwrap();
        let offset = 3 * line.len() as u64;
        let tail = digest(&open(&path).unwrap(), offset).unwrap();
        let mut calls = 0;
        let mut cursor = Cursor::default();
        let mut sessions = Sessions::new();
        cursor
            .send(
                &path,
                "test",
                Some((offset, tail)),
                &mut sessions,
                &mut || {
                    calls += 1;
                    Ok(())
                },
                |frame| {
                    assert_eq!(frame["offset"], offset);
                    OpenOptions::new().append(true).open(&path)?.write_all(line)
                },
            )
            .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(cursor.offset, 4 * line.len() as u64);
        let mut frames = Vec::new();
        cursor
            .send(
                &path,
                "test",
                None,
                &mut sessions,
                &mut || Ok(()),
                |frame| {
                    frames.push(frame);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["offset"], 4 * line.len());
        assert_eq!(frames[0]["content"], STANDARD.encode(line));
    }

    #[test]
    fn idle_partial_record_is_rechecked_only_when_metadata_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        fs::write(&path, b"{\"session\":\"pending\",\"ts\":1}").unwrap();
        let mut cursor = Cursor::default();
        let mut sessions = Sessions::new();
        for _ in 0..2 {
            cursor
                .send(&path, "test", None, &mut sessions, &mut || Ok(()), |_| {
                    panic!("partial record")
                })
                .unwrap();
            let m = path.metadata().unwrap();
            assert_eq!(
                unchanged(cursor.checked.as_ref().unwrap(), &m),
                m.ctime_nsec() != 0
            );
            assert_eq!(cursor.offset, 0);
        }
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        cursor
            .send(&path, "test", None, &mut sessions, &mut || Ok(()), |_| {
                Ok(())
            })
            .unwrap();
        assert!(sessions.contains_key("pending"));
    }
}
