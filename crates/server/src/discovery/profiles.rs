//! Profile hints narrow directory lookup. A live registry or a matching Codex session header proves the association.
use super::{Session, children, events::Events, integer, scan, string};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) fn profile_name(home: &Path) -> &str {
    match home.file_name().and_then(|p| p.to_str()).unwrap_or("") {
        ".claude" => "claude",
        ".claude-ollama" => "ollama",
        name => name.trim_start_matches('.'),
    }
}
fn mine(path: &Path) -> bool {
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    path.metadata().is_ok_and(|m| m.uid() == euid)
}
pub(super) fn owned_file(root: &Path, file: &Path) -> Option<PathBuf> {
    let base = fs::canonicalize(root).ok()?;
    let actual = fs::canonicalize(file).ok()?;
    (actual.starts_with(base) && mine(&actual) && actual.is_file()).then_some(actual)
}

pub(super) fn select_claude(rows: Vec<Session>, events: &Events) -> Vec<Session> {
    let mut unique = Vec::<Session>::new();
    for row in rows {
        if let Some(previous) = unique
            .iter_mut()
            .find(|s| s.session_id == row.session_id && s.agent_pid == row.agent_pid)
        {
            let preferred = |s: &Session| {
                (
                    prefer_home(s, events, Path::new(&s.config_dir)),
                    !s.transcript_path.is_empty(),
                )
            };
            if preferred(&row) > preferred(previous) {
                *previous = row;
            }
        } else {
            unique.push(row);
        }
    }
    unique
}
pub(super) fn session_homes(
    agent: &str,
    events: &Events,
    panes: &scan::Panes,
    procs: &scan::Processes,
) -> HashMap<PathBuf, Vec<(String, i32)>> {
    let mut result = HashMap::<_, Vec<_>>::new();
    for event in events
        .latest
        .values()
        .filter(|e| e.agent == agent && !e.agent_home.is_empty() && !e.ended())
    {
        if scan::pane_for(event.pid, panes, procs, &event.tmux, &event.cwd).is_some() {
            result
                .entry(PathBuf::from(&event.agent_home))
                .or_default()
                .push((event.id.clone(), event.pid));
        }
    }
    result
}
pub(super) fn local_homes(
    agent: &str,
    defaults: &[PathBuf],
    infer: bool,
    hints: &HashMap<PathBuf, Vec<(String, i32)>>,
    events: &Events,
) -> Vec<PathBuf> {
    let mut paths = defaults.to_vec();
    if infer {
        let env_name = if agent == "claude" {
            "CLAUDE_CONFIG_DIR"
        } else {
            "CODEX_HOME"
        };
        if let Some(path) = env::var_os(env_name).filter(|p| !p.is_empty()) {
            paths.push(path.into());
        }
        if let Some(home) = env::var_os("HOME") {
            let mut siblings = children(Path::new(&home));
            siblings.sort();
            paths.extend(siblings.into_iter().filter(|p| {
                let name = p.file_name().and_then(|v| v.to_str()).unwrap_or("");
                (name == format!(".{agent}")
                    || name.starts_with(&format!(".{agent}-"))
                    || name.starts_with(&format!(".{agent}.")))
                    && p.join("sessions").is_dir()
                    && mine(p)
            }));
        }
        for (home, sessions) in hints {
            if paths.contains(home) || !mine(home) {
                continue;
            }
            let verified = if agent == "claude" {
                sessions
                    .iter()
                    .any(|(id, pid)| verified_registry(home, id, *pid))
            } else {
                sessions.iter().any(|(id, _)| {
                    events
                        .latest
                        .get(id)
                        .is_some_and(|e| verified_rollout(home, Path::new(&e.transcript_path), id))
                }) || scan::Rollouts::files(home)
                    .iter()
                    .any(|p| sessions.iter().any(|(id, _)| verified_rollout(home, p, id)))
            };
            if !verified {
                continue;
            }
            paths.push(home.clone());
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|p| p.is_dir() && fs::canonicalize(p).is_ok_and(|actual| seen.insert(actual)));
    paths
}
fn verified_registry(home: &Path, id: &str, pid: i32) -> bool {
    let dir = home.join("sessions");
    let Some(file) = owned_file(&dir, &dir.join(format!("{pid}.json"))) else {
        return false;
    };
    let row: Option<serde_json::Value> = fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    row.is_some_and(|v| string(&v, "sessionId") == id && integer(&v, "pid") == Some(pid.into()))
}
pub(super) fn codex_header(bytes: &[u8], id: &str) -> bool {
    let Some(first) = bytes.split(|b| *b == b'\n').next() else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(first) else {
        return false;
    };
    let payload = &v["payload"];
    v["type"] == "session_meta" && (payload["id"] == id || payload["session_id"] == id)
}
pub(super) fn verified_rollout(home: &Path, path: &Path, id: &str) -> bool {
    if !path.file_name().and_then(|v| v.to_str()).is_some_and(|n| {
        n.starts_with("rollout-")
            && (n.ends_with(&format!("{id}.jsonl"))
                || (n.contains(&format!("{id}_")) && n.ends_with(".jsonl")))
    }) {
        return false;
    }
    let Ok(actual) = fs::canonicalize(path) else {
        return false;
    };
    let safe = ["sessions", "archived_sessions"]
        .iter()
        .any(|p| fs::canonicalize(home.join(p)).is_ok_and(|root| actual.starts_with(root)));
    if !safe || !mine(path) || !path.is_file() {
        return false;
    }
    let Ok(f) = File::open(path) else {
        return false;
    };
    let mut first = Vec::new();
    BufReader::new(f)
        .take(524288)
        .read_until(b'\n', &mut first)
        .is_ok()
        && codex_header(&first, id)
}
pub(super) fn prefer_home(row: &Session, events: &Events, path: &Path) -> bool {
    events.latest.get(&row.session_id).is_some_and(|e| {
        e.pid == row.agent_pid && !e.agent_home.is_empty() && Path::new(&e.agent_home) == path
    })
}
