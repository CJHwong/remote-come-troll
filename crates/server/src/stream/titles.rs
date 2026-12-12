//! Index names win over the first user prompt. Walk rollout directories at most
//! once a minute, regardless of how many quiet sessions need a fallback title.
use super::{Sessions, now};
use crate::discovery::Rollouts;
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    env, fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Default)]
pub(super) struct Titles {
    indexed: Option<Instant>,
    paths: HashMap<String, PathBuf>,
    fallback: HashMap<String, String>,
}
fn profiles() -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    if let Some(home) = env::var_os("HOME")
        && let Ok(entries) = fs::read_dir(home)
    {
        paths.extend(
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".codex"))
                .map(|e| e.path()),
        );
    }
    if let Some(dir) = env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
        paths.insert(dir.into());
    }
    paths
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect()
}
fn clean(s: &str) -> String {
    static NL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\n\r\t]+").unwrap());
    NL.replace_all(s, " ").chars().take(200).collect()
}
fn prompt(path: &Path) -> Option<String> {
    let file = super::open(path).ok()?;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let p = &row["payload"];
        if p["role"] != "user" {
            continue;
        }
        let text = match p["content"].as_array() {
            Some(parts) => parts
                .iter()
                .filter_map(|v| v["text"].as_str())
                .collect::<Vec<_>>()
                .join(" "),
            None => p["message"].as_str().unwrap_or_default().into(),
        };
        if !text.trim().is_empty() {
            return Some(clean(text.trim()));
        }
    }
    None
}
impl Titles {
    fn index(
        &mut self,
        profiles: &BTreeSet<PathBuf>,
        progress: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if self
            .indexed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return Ok(());
        }
        static NAME: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^rollout-\d{4}-\d\d-\d\dT\d\d-\d\d-\d\d-(.+)\.jsonl$").unwrap()
        });
        self.paths.clear();
        for home in profiles {
            progress()?;
            let mut files = Rollouts::files(home);
            files.sort();
            for path in files {
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if let Some(capture) = NAME.captures(name) {
                    self.paths.entry(capture[1].into()).or_insert(path);
                }
            }
        }
        self.indexed = Some(Instant::now());
        Ok(())
    }
    pub(super) fn read(
        &mut self,
        sessions: &Sessions,
        progress: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<HashMap<String, String>> {
        self.read_profiles(&profiles(), sessions, progress)
    }
    fn read_profiles(
        &mut self,
        profiles: &BTreeSet<PathBuf>,
        sessions: &Sessions,
        progress: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<HashMap<String, String>> {
        let mut visited = HashSet::new();
        let mut names = HashMap::new();
        let mut dates = HashMap::new();
        for home in profiles {
            let Ok(path) = home.join("session_index.jsonl").canonicalize() else {
                continue;
            };
            if !visited.insert(path.clone()) {
                continue;
            }
            let Ok(file) = super::open(&path) else {
                continue;
            };
            let mut latest = HashMap::new();
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                progress()?;
                let Ok(row) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let (Some(id), Some(title)) = (row["id"].as_str(), row["thread_name"].as_str())
                else {
                    continue;
                };
                if !title.is_empty() && sessions.contains_key(id) {
                    let date = row["updated_at"].as_str().and_then(|s| {
                        OffsetDateTime::parse(s, &Rfc3339)
                            .or_else(|_| OffsetDateTime::parse(&format!("{s}Z"), &Rfc3339))
                            .ok()
                    });
                    latest.insert(id.to_owned(), (date, clean(title)));
                }
            }
            for (id, (date, name)) in latest {
                if dates.get(&id).is_none_or(|d| *d <= date) {
                    dates.insert(id.clone(), date);
                    names.insert(id, name);
                }
            }
        }
        let cutoff = now() as f64 - 86400.;
        for (id, session) in sessions {
            if session.ts >= cutoff || names.contains_key(id) {
                continue;
            }
            if let Some(name) = self.fallback.get(id) {
                names.insert(id.clone(), name.clone());
                continue;
            }
            self.index(profiles, progress)?;
            if let Some(path) = self.paths.get(id) {
                progress()?;
                if let Some(title) = prompt(path) {
                    self.fallback.insert(id.clone(), title.clone());
                    names.insert(id.clone(), title);
                }
            }
        }
        Ok(names)
    }
}

#[test]
fn fallback_scans_once_across_sessions_and_heartbeats() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("sessions/2026/12/11");
    fs::create_dir_all(&dir).unwrap();
    let profiles = BTreeSet::from([home.path().to_path_buf()]);
    let mut sessions = Sessions::new();
    for n in 0..10 {
        let id = format!("session-{n}");
        fs::write(
            dir.join(format!("rollout-2026-12-11T12-00-00-{id}.jsonl")),
            r#"{"payload":{"role":"user","message":"hello"}}"#,
        )
        .unwrap();
        sessions.insert(id, Default::default());
    }
    let mut cache = Titles::default();
    let mut count = 0;
    let names = cache
        .read_profiles(&profiles, &sessions, &mut || {
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(names.len(), 10);
    assert_eq!(count, 11);
    cache.fallback.clear();
    let at = cache.indexed;
    assert_eq!(
        cache
            .read_profiles(&profiles, &sessions, &mut || Ok(()))
            .unwrap(),
        names
    );
    assert_eq!(at, cache.indexed);
}
