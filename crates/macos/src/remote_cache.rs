//! A remote cursor is the end of the last complete record on disk.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) const FRAME_LIMIT: usize = 1_048_576;
pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty() && !matches!(host, "." | "..") && !host.contains('/') && !host.contains('\0')
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame {
    Hello {
        host: String,
        protocol: u64,
    },
    Chunk {
        file: String,
        offset: u64,
        content: String,
    },
    Progress {
        time: i64,
    },
    Status {
        time: i64,
        alive: BTreeMap<String, bool>,
        titles: Option<BTreeMap<String, String>>,
    },
    Error {
        error: Option<String>,
    },
}
#[derive(PartialEq, Debug)]
pub(super) enum Update {
    None,
    Events,
    Status,
}
pub(super) struct Cache {
    host: String,
    dir: PathBuf,
    hello: bool,
}

impl Cache {
    pub(super) fn open(host: &str, root: &Path) -> io::Result<Self> {
        if !valid_host(host) {
            return Err(invalid("invalid remote host"));
        }
        let dir = root.join(host).join("hosts");
        for path in [root, root.join(host).as_path(), dir.as_path()] {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
            if !fs::symlink_metadata(path)?.is_dir() {
                return Err(invalid("remote cache directory must be a real directory"));
            }
        }
        Ok(Self {
            host: host.into(),
            dir,
            hello: false,
        })
    }
    fn log(&self, name: &str) -> io::Result<PathBuf> {
        let date = name
            .strip_prefix(&self.host)
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.strip_suffix(".jsonl"))
            .unwrap_or("");
        let valid = date.len() == 10
            && date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            });
        if !valid {
            return Err(invalid("invalid remote log filename"));
        }
        Ok(self.dir.join(name))
    }
    pub(super) fn request(&self) -> io::Result<Vec<u8>> {
        let mut offsets = BTreeMap::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".jsonl") || name.contains(".sync-conflict") {
                continue;
            }
            offsets.insert(name.clone(), cursor(&self.log(&name)?)?);
        }
        let mut bytes = serde_json::to_vec(
            &json!({"protocol":1,"offsets":offsets,"progress":true,"windowDays":7}),
        )?;
        bytes.push(b'\n');
        if bytes.len() > FRAME_LIMIT {
            return Err(invalid("remote request exceeds 1 MiB"));
        }
        Ok(bytes)
    }
    pub(super) fn accept(&mut self, line: &[u8]) -> io::Result<Update> {
        let frame = serde_json::from_slice::<Frame>(line)?;
        match frame {
            Frame::Error { error } => Err(invalid(
                error.unwrap_or_else(|| "remote stream failed".into()),
            )),
            Frame::Hello { host, protocol } => {
                if self.hello || host != self.host || protocol != 1 {
                    return Err(invalid("remote host or protocol mismatch"));
                }
                self.hello = true;
                Ok(Update::None)
            }
            _ if !self.hello => Err(invalid("stream did not identify its host")),
            Frame::Progress { time } => {
                let _ = time;
                Ok(Update::None)
            }
            Frame::Chunk {
                file,
                offset,
                content,
            } => {
                let bytes = STANDARD.decode(content).map_err(io::Error::other)?;
                if bytes.last() != Some(&b'\n') {
                    return Err(invalid("incomplete remote stream chunk"));
                }
                let mut log = open_log(&self.log(&file)?, true)?;
                if log.seek(SeekFrom::End(0))? != offset {
                    return Err(invalid("remote cursor mismatch"));
                }
                if let Err(e) = log.write_all(&bytes) {
                    log.set_len(offset)?;
                    return Err(e);
                }
                Ok(Update::Events)
            }
            Frame::Status {
                time,
                alive,
                titles,
            } => {
                if let Some(titles) = titles {
                    self.write_json("titles.json", &titles)?;
                }
                self.write_json("alive.json", &json!({"time":time,"alive":alive}))?;
                Ok(Update::Status)
            }
        }
    }
    fn write_json(&self, name: &str, data: &impl serde::Serialize) -> io::Result<()> {
        // A File has no buffer. Direct serialization makes one system call per JSON token.
        let bytes = serde_json::to_vec(data)?;
        let tmp = self.dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        fs::rename(tmp, self.dir.join(name))
    }
}
fn open_log(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("remote log must be a regular file"));
    }
    Ok(file)
}
fn cursor(path: &Path) -> io::Result<Value> {
    let mut file = open_log(path, false)?;
    let mut offset = file.seek(SeekFrom::End(0))?;
    let start = offset.saturating_sub(65536);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    if !tail.is_empty() && tail.last() != Some(&b'\n') {
        offset = match tail.iter().rposition(|b| *b == b'\n') {
            Some(n) => start + n as u64 + 1,
            None if start == 0 => 0,
            None => return Err(invalid("remote log record exceeds 64 KiB")),
        };
        file.set_len(offset)?;
    }
    file.seek(SeekFrom::Start(offset.saturating_sub(4096)))?;
    tail.clear();
    file.read_to_end(&mut tail)?;
    Ok(
        json!({"offset":offset,"tail":Sha256::digest(tail).iter().map(|b| format!("{b:02x}")).collect::<String>()}),
    )
}
