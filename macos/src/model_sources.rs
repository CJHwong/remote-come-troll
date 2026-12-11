use super::directory;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::mem::MaybeUninit;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) fn local_host() -> String {
    let mut buf = [0i8; 256];
    // gethostname initializes the buffer on success. Reserve the last byte for NUL.
    if unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len() - 1) } != 0 {
        return String::new();
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    name.strip_suffix(".local").unwrap_or(&name).into()
}
pub(super) fn process_alive(pid: i32, started: &str) -> bool {
    if pid <= 0 {
        return false;
    }
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // libproc initializes exactly one proc_bsdinfo on a successful full-size read.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return false;
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_status == 5 {
        return false;
    }
    if started.is_empty() {
        return true;
    }
    let start = info.pbi_start_tvsec as libc::time_t;
    let mut time = MaybeUninit::uninit();
    if unsafe { libc::localtime_r(&start, time.as_mut_ptr()) }.is_null() {
        return false;
    }
    let time = unsafe { time.assume_init() };
    let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let stamp = format!(
        "{} {} {} {:02}:{:02}:{:02} {}",
        days[time.tm_wday as usize],
        months[time.tm_mon as usize],
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
        time.tm_year + 1900
    );
    stamp
        .split_ascii_whitespace()
        .eq(started.split_ascii_whitespace())
}
#[derive(Deserialize)]
struct IndexLine {
    id: String,
    thread_name: String,
    updated_at: Option<String>,
}
struct Index {
    stamp: (u64, u64, i64, i64),
    names: HashMap<String, (String, String)>,
}
#[derive(Default)]
pub(super) struct Indexes {
    files: HashMap<PathBuf, Index>,
    merged: HashMap<String, String>,
}
impl Indexes {
    pub(super) fn read(&mut self, home: &Path) -> io::Result<&HashMap<String, String>> {
        let mut profiles = directory(home)?
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(".codex"))
            })
            .collect::<Vec<_>>();
        if let Some(custom) = std::env::var_os("CODEX_HOME") {
            profiles.push(custom.into());
        }
        if let Some(settings) = crate::settings() {
            profiles.push(settings.codex_home.clone());
        }
        profiles.sort();
        let mut visited = HashSet::new();
        let mut changed = false;
        let mut ordered = Vec::new();
        for profile in profiles {
            let Ok(path) = fs::canonicalize(profile.join("session_index.jsonl")) else {
                continue;
            };
            if !visited.insert(path.clone()) {
                continue;
            }
            ordered.push(path.clone());
            let meta = fs::metadata(&path)?;
            let stamp = (meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec());
            if self.files.get(&path).is_some_and(|idx| idx.stamp == stamp) {
                continue;
            }
            let mut names = HashMap::new();
            let reader = BufReader::new(File::open(&path)?);
            for line in reader.split(b'\n') {
                let Ok(entry) = serde_json::from_slice::<IndexLine>(&line?) else {
                    continue;
                };
                if entry.thread_name.is_empty() {
                    continue;
                }
                let mut title = String::new();
                let mut whitespace = false;
                for c in entry.thread_name.chars() {
                    if matches!(c, '\n' | '\r' | '\t') {
                        if !whitespace {
                            title.push(' ');
                        }
                        whitespace = true;
                    } else {
                        title.push(c);
                        whitespace = false;
                    }
                }
                names.insert(
                    entry.id,
                    (
                        entry.updated_at.unwrap_or_default(),
                        title.chars().take(200).collect(),
                    ),
                );
            }
            self.files.insert(path, Index { stamp, names });
            changed = true;
        }
        changed |= self.files.len() != visited.len();
        self.files.retain(|p, _| visited.contains(p));
        if changed {
            let mut latest: HashMap<&String, &(String, String)> = HashMap::new();
            for path in &ordered {
                for (id, name) in &self.files[path].names {
                    if latest.get(id).is_none_or(|last| name.0 >= last.0) {
                        latest.insert(id, name);
                    }
                }
            }
            self.merged = latest
                .into_iter()
                .map(|(id, name)| (id.clone(), name.1.clone()))
                .collect();
        }
        Ok(&self.merged)
    }
}
