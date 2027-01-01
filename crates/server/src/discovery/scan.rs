use super::events::{Event, Events};
use super::{Session, children, integer, string, valid_id};
use crate::{
    terminal::{Pane, Proc, is_descendant},
    transport::{Host, local_program, remote_path_expr, remote_program},
};
use rc_troll_agents::{Agent, CLAUDE, CODEX};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) type Panes = HashMap<String, Pane>;
pub(super) type Processes = HashMap<i32, Proc>;
pub(super) fn pane_for<'a>(
    pid: i32,
    panes: &'a Panes,
    procs: &Processes,
    preferred: &str,
    cwd: &str,
) -> Option<&'a Pane> {
    let proc = procs.get(&pid)?;
    if proc.stat.starts_with('Z') {
        return None;
    }
    if let Some(p) = panes.get(preferred.rsplit('.').next().unwrap_or(""))
        && is_descendant(procs, pid, p.pane_pid)
    {
        return Some(p);
    }
    panes
        .values()
        .filter(|p| is_descendant(procs, pid, p.pane_pid))
        .min_by_key(|p| (p.cwd != cwd, p.pane_id.as_str()))
}
pub(super) fn clean_title<'a>(title: &'a str, host: &str) -> &'a str {
    let title = title
        .trim()
        .trim_start_matches(|c| "✳✻✽✢✶✷✸✹✺✱✲⠁⠂⠄⡀⢀⠠⠐⠈ ".contains(c))
        .trim();
    if title.trim_end_matches(".local") == host.trim_end_matches(".local") {
        ""
    } else {
        title
    }
}
pub(super) fn project(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}
pub(super) fn local_registry(profile: &Path) -> Vec<Value> {
    children(&profile.join("sessions"))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| super::profiles::owned_file(&profile.join("sessions"), &p))
        .filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok())
        .collect()
}
pub(super) async fn official(
    host: &Host,
    binary: &str,
    profile: &str,
) -> Result<Vec<Value>, String> {
    let result = match host {
        Host::Local => {
            let bin = local_program(binary).ok_or_else(|| format!("could not locate {binary}"))?;
            host.run(
                &[
                    "env",
                    &format!("CLAUDE_CONFIG_DIR={profile}"),
                    bin.to_str().ok_or("invalid agent binary path")?,
                    "agents",
                    "--json",
                ],
                None,
                15,
            )
            .await?
        }
        Host::Remote { .. } => {
            host.raw(
                &format!(
                    "env CLAUDE_CONFIG_DIR={} {} agents --json",
                    remote_path_expr(profile),
                    remote_program(binary)
                ),
                None,
                15,
            )
            .await?
        }
    };
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_owned());
    }
    let data = &result.stdout;
    for (pos, _) in data.iter().enumerate().filter(|(_, b)| **b == b'[') {
        let mut values =
            serde_json::Deserializer::from_slice(&data[pos..]).into_iter::<Vec<Value>>();
        if let Some(Ok(rows)) = values.next() {
            return Ok(rows);
        }
    }
    Err("claude agents returned invalid JSON".into())
}
fn session_id(row: &Value) -> &str {
    row["sessionId"]
        .as_str()
        .or_else(|| row["session_id"].as_str())
        .unwrap_or("")
}
pub(super) fn missing_claude(
    panes: &Panes,
    procs: &Processes,
    registry: &[Value],
    events: &Events,
) -> bool {
    // The registry supplies Claude's current status. Hooks identify installations without a registry.
    // Only an actual Claude process in tmux can require the expensive live-list fallback.
    let known: HashSet<_> = registry
        .iter()
        .filter(|row| {
            valid_id(session_id(row))
                && !string(row, "status").is_empty()
                && string(row, "status") != "unknown"
        })
        .filter_map(|row| integer(row, "pid").and_then(|n| i32::try_from(n).ok()))
        .collect();
    let reported: HashSet<_> = events
        .latest
        .values()
        .filter(|e| e.agent == CLAUDE.runtime() && !e.ended())
        .map(|e| e.pid)
        .collect();
    procs.iter().any(|(&pid, p)| {
        (CLAUDE.runs_as(&p.comm) || reported.contains(&pid))
            && !known.contains(&pid)
            && pane_for(pid, panes, procs, "", "").is_some()
    })
}
pub(super) struct Origin<'a> {
    pub host: &'a str,
    pub hostname: &'a str,
    pub ssh: &'a str,
    pub profile: &'a str,
    pub config: &'a str,
}
/// Note when the scan began to read the files behind these rows. An earlier time is safe, because
/// it only delays a prompt until the next scan.
pub(super) fn stamp(rows: &mut [Session], read_at: i64) {
    for row in rows {
        row.status_read_at = Some(read_at);
    }
}
impl Origin<'_> {
    /// The title that the agent gave the pane. tmux starts a pane with the name that the system
    /// has at that moment, and the saved name of this machine can be another one.
    fn title<'a>(&self, pane: &'a Pane) -> &'a str {
        let title = clean_title(&pane.title, self.hostname);
        let live = (self.host == "Local").then(rc_troll_hooks::host::live);
        match live {
            Some(Ok(live)) => clean_title(title, &live),
            _ => title,
        }
    }
}
pub(super) fn claude_rows(
    origin: &Origin,
    panes: &Panes,
    procs: &Processes,
    registry: &[Value],
    official: &[Value],
) -> Vec<Session> {
    let mut sessions = Vec::new();
    let mut used = HashSet::new();
    for row in official.iter().chain(registry) {
        let id = session_id(row);
        if !valid_id(id) || used.contains(id) {
            continue;
        }
        let pid = integer(row, "pid")
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(0);
        let meta = registry
            .iter()
            .find(|v| session_id(v) == id && integer(v, "pid") == Some(pid as i64))
            .unwrap_or(row);
        let cwd = string(row, "cwd");
        let cwd = if cwd.is_empty() {
            string(meta, "cwd")
        } else {
            cwd
        };
        let Some(pane) = pane_for(pid, panes, procs, string(meta, "tmux"), cwd) else {
            continue;
        };
        let local = origin.host == "Local";
        let cwd = if cwd.is_empty() && !local {
            &pane.cwd
        } else {
            cwd
        };
        let official_status = string(row, "status");
        let raw = if official_status.is_empty() || official_status == "unknown" {
            string(meta, "status")
        } else {
            official_status
        };
        let status = match raw {
            "waiting" => "needs_you",
            "shell" => "idle",
            "busy" | "idle" | "needs_you" => raw,
            _ => "unknown",
        };
        let detail = if raw == "waiting" {
            first([
                string(row, "waitingFor"),
                string(meta, "waitingFor"),
                "input needed",
            ])
        } else {
            ""
        };
        let name = if local {
            first([
                origin.title(pane),
                string(meta, "name"),
                string(row, "name"),
            ])
        } else {
            first([
                string(row, "name"),
                origin.title(pane),
                string(meta, "name"),
            ])
        };
        let title = if name.is_empty() {
            &id[..id.len().min(8)]
        } else {
            name
        };
        // A name from /rename counts more than the title that the agent finds by itself.
        let chosen = string(meta, "name").trim();
        let named = string(meta, "nameSource") == "user" && !chosen.is_empty();
        let title = if named { chosen } else { title };
        let transcript = if local {
            claude_transcript(Path::new(origin.config), cwd, id)
        } else if !cwd.is_empty() {
            format!(
                "{}/projects/{}/{id}.jsonl",
                origin.config.trim_end_matches('/'),
                project(cwd)
            )
        } else {
            String::new()
        };
        let start = integer(meta, "startedAt").or_else(|| integer(row, "startedAt"));
        let updated =
            integer(meta, "updatedAt").or_else(|| if local { mtime(&transcript) } else { start });
        sessions.push(Session {
            session_id: id.into(),
            runtime: CLAUDE.runtime().into(),
            profile: origin.profile.into(),
            title: title.into(),
            named,
            status: status.into(),
            dot_state: String::new(),
            needs_input: status == "needs_you",
            status_detail: detail.into(),
            status_official: matches!(raw, "busy" | "idle" | "waiting" | "needs_you" | "shell"),
            official: rc_troll_session::Official::parse(raw),
            status_updated_at: integer(meta, "statusUpdatedAt")
                .or_else(|| integer(meta, "updatedAt")),
            cwd: cwd.into(),
            pane_id: pane.pane_id.clone(),
            tmux_target: if local && !string(meta, "tmux").is_empty() {
                string(meta, "tmux").into()
            } else {
                pane.target.clone()
            },
            agent_pid: pid,
            transcript_path: transcript,
            seen: pane.seen.clone(),
            started_at: start,
            process_started: procs
                .get(&pid)
                .map(|p| p.started.clone())
                .unwrap_or_default(),
            updated_at: updated,
            config_dir: origin.config.into(),
            host: origin.host.into(),
            ssh: origin.ssh.into(),
            thread_verified: false,
            ..Default::default()
        });
        used.insert(id);
    }
    sessions
}
fn first<const N: usize>(texts: [&str; N]) -> &str {
    texts
        .into_iter()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("")
}
fn mtime(path: &str) -> Option<i64> {
    Some(
        Path::new(path)
            .metadata()
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as i64,
    )
}
fn claude_transcript(profile: &Path, cwd: &str, id: &str) -> String {
    let directory = profile.join("projects");
    let filename = format!("{id}.jsonl");
    let direct = directory.join(project(cwd)).join(&filename);
    if !cwd.is_empty()
        && let Some(path) = super::profiles::owned_file(&directory, &direct)
    {
        return path.to_string_lossy().into_owned();
    }
    children(&directory)
        .into_iter()
        .filter_map(|p| super::profiles::owned_file(&directory, &p.join(&filename)))
        .max_by_key(|p| p.metadata().ok().and_then(|m| m.modified().ok()))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The sessions that `agent` reported and that have not ended. An event of another agent, or
/// of one that nobody knows, never counts.
pub(super) fn live_threads<'a>(
    agent: &'static dyn Agent,
    events: &'a Events,
) -> impl Iterator<Item = &'a Event> {
    let live = move |e: &&Event| e.agent == agent.runtime() && !e.ended();
    let single = agent.holds_one_session();
    events.latest.values().filter(live).filter(move |e| {
        let mut others = events.latest.values().filter(live);
        !single || !others.any(|other| other.pid == e.pid && other.position > e.position)
    })
}

/// A hook run by a shared app-server daemon has no tmux pane. When one unclaimed
/// pane in the same folder runs this agent, attach the event to that pane process.
fn orphan_pane<'a>(
    agent: &dyn Agent,
    event: &Event,
    panes: &'a Panes,
    procs: &Processes,
    claimed: &HashSet<String>,
) -> Option<(&'a Pane, i32)> {
    if !event.tmux.is_empty() || event.cwd.is_empty() {
        return None;
    }
    let cwd = event.cwd.trim_end_matches('/');
    let mut found = Vec::new();
    for pane in panes.values() {
        if pane.cwd.trim_end_matches('/') != cwd || claimed.contains(&pane.pane_id) {
            continue;
        }
        let pid = procs
            .values()
            .filter(|proc| {
                agent.runs_as(&proc.comm)
                    && !proc.stat.starts_with('Z')
                    && proc.pid != pane.pane_pid
                    && is_descendant(procs, proc.pid, pane.pane_pid)
            })
            .map(|proc| proc.pid)
            .max();
        if let Some(pid) = pid {
            found.push((pane, pid));
        }
    }
    (found.len() == 1).then(|| found[0])
}

/// The rows of an agent whose sessions come from its events.
pub(super) fn event_rows(
    agent: &'static dyn Agent,
    origin: &Origin,
    panes: &Panes,
    procs: &Processes,
    events: &Events,
) -> Vec<Session> {
    let mut claimed = HashSet::new();
    let mut rows = Vec::new();
    for e in live_threads(agent, events) {
        let (pane, pid) = match pane_for(e.pid, panes, procs, &e.tmux, &e.cwd) {
            Some(pane) => (pane, e.pid),
            None => match orphan_pane(agent, e, panes, procs, &claimed) {
                Some(found) => found,
                None => continue,
            },
        };
        claimed.insert(pane.pane_id.clone());
        let local = origin.host == "Local";
        let title = if local {
            events.title(&e.id)
        } else {
            e.title.trim()
        };
        let (status, detail) = e.mapped().unwrap_or(("unknown", ""));
        let source = if e.tmux.is_empty() {
            &pane.target
        } else {
            &e.tmux
        };
        rows.push(Session {
            session_id: e.id.clone(),
            runtime: agent.runtime().into(),
            profile: origin.profile.into(),
            title: if title.is_empty() {
                origin.title(pane).to_owned()
            } else {
                title.into()
            },
            status: status.into(),
            status_detail: detail.into(),
            status_official: false,
            dot_state: String::new(),
            needs_input: false,
            seen: pane.seen.clone(),
            cwd: if e.cwd.is_empty() {
                pane.cwd.clone()
            } else {
                e.cwd.clone()
            },
            pane_id: pane.pane_id.clone(),
            tmux_target: source.into(),
            agent_pid: pid,
            transcript_path: String::new(),
            started_at: None,
            process_started: procs[&pid].started.clone(),
            updated_at: (e.ts != 0.).then_some((e.ts * 1000.) as i64),
            config_dir: origin.config.into(),
            host: origin.host.into(),
            ssh: origin.ssh.into(),
            thread_verified: agent.runs_as(&procs[&pid].comm),
            ..Default::default()
        });
    }
    rows
}
pub(super) fn complete_titles(rows: &mut [Session]) {
    for s in rows.iter_mut().filter(|s| s.title.is_empty()) {
        s.title = s.session_id.chars().take(12).collect();
    }
}
pub(crate) struct Rollouts {
    indexed: Option<SystemTime>,
    scanned: std::time::Instant,
    paths: Vec<PathBuf>,
    pub titles: HashMap<String, String>,
}
impl Rollouts {
    pub fn files(home: &Path) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for year in children(&home.join("sessions")) {
            for month in children(&year) {
                for day in children(&month) {
                    paths.extend(
                        children(&day)
                            .into_iter()
                            .filter(|p| p.extension().is_some_and(|x| x == "jsonl")),
                    );
                }
            }
        }
        paths.extend(
            children(&home.join("archived_sessions"))
                .into_iter()
                .filter(|p| p.extension().is_some_and(|x| x == "jsonl")),
        );
        paths
    }
    pub fn read(home: &Path) -> Self {
        let paths = Self::files(home);
        let mut titles = HashMap::new();
        let index = home.join("session_index.jsonl");
        if index.is_file()
            && let Ok(file) = File::open(index)
        {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let (Some(id), Some(title)) = (v["id"].as_str(), v["thread_name"].as_str()) {
                    titles.insert(id.into(), title.into());
                }
            }
        }
        Self {
            indexed: home
                .join("session_index.jsonl")
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok()),
            scanned: std::time::Instant::now(),
            paths,
            titles,
        }
    }
    pub fn outdated(&self, home: &Path, rows: &[Session]) -> bool {
        self.scanned.elapsed() > std::time::Duration::from_secs(30)
            || home
                .join("session_index.jsonl")
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                != self.indexed
            || rows.iter().any(|s| self.path(&s.session_id).is_empty())
    }
    pub fn path(&self, id: &str) -> String {
        self.paths
            .iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(id))
            })
            .max_by_key(|p| {
                (
                    !p.parent().is_some_and(|v| v.ends_with("archived_sessions")),
                    p.metadata().ok().and_then(|m| m.modified().ok()),
                )
            })
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    pub(super) fn fallback(
        &self,
        origin: &Origin,
        known: &[Session],
        panes: &Panes,
        procs: &Processes,
        events: &Events,
    ) -> Vec<Session> {
        let mut missing = Vec::new();
        for p in panes
            .values()
            .filter(|p| !known.iter().any(|s| s.pane_id == p.pane_id))
        {
            let pid = procs
                .values()
                .filter(|proc| {
                    CODEX.runs_as(&proc.comm)
                        && !proc.stat.starts_with('Z')
                        && proc.pid != p.pane_pid
                        && is_descendant(procs, proc.pid, p.pane_pid)
                })
                .map(|p| p.pid)
                .max();
            if let Some(pid) = pid {
                missing.push((p, pid));
            }
        }
        // A working directory alone cannot distinguish two Codex panes.
        // Never let a newer transcript mtime displace a verified target.
        let mut folders = HashSet::new();
        let mut ambiguous = HashSet::new();
        for (pane, _) in &missing {
            let cwd = pane.cwd.as_str();
            if !folders.insert(cwd)
                || known
                    .iter()
                    .any(|s| s.cwd == cwd || panes.get(&s.pane_id).is_some_and(|p| p.cwd == cwd))
            {
                ambiguous.insert(cwd);
            }
        }
        missing.retain(|(pane, _)| !pane.cwd.is_empty() && !ambiguous.contains(pane.cwd.as_str()));
        if missing.is_empty() {
            return vec![];
        }
        let cutoff = SystemTime::now() - std::time::Duration::from_secs(2 * 86400);
        let mut recent = self
            .paths
            .iter()
            .filter(|p| !p.parent().is_some_and(|v| v.ends_with("archived_sessions")))
            .filter_map(|p| {
                let m = p.metadata().ok()?.modified().ok()?;
                (m >= cutoff).then_some((m, p))
            })
            .collect::<Vec<_>>();
        recent.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut rows = Vec::new();
        for (_, path) in recent.into_iter().take(60) {
            let Ok(file) = File::open(path) else {
                continue;
            };
            let mut line = String::new();
            if BufReader::new(file).read_line(&mut line).is_err() {
                continue;
            }
            let Ok(meta) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if meta["type"] != "session_meta" {
                continue;
            }
            let info = &meta["payload"];
            let id = first([string(info, "session_id"), string(info, "id")]);
            if !valid_id(id)
                || known.iter().any(|s| s.session_id == id)
                || events.latest.contains_key(id)
            {
                continue;
            }
            for (pane, pid) in missing.extract_if(.., |(pane, _)| pane.cwd == string(info, "cwd")) {
                let path = path.to_string_lossy().into_owned();
                let title = self.titles.get(id).map(String::as_str).unwrap_or("");
                rows.push(Session {
                    session_id: id.into(),
                    runtime: CODEX.runtime().into(),
                    profile: "codex".into(),
                    title: first([title, origin.title(pane)]).into(),
                    status: "unknown".into(),
                    cwd: pane.cwd.clone(),
                    pane_id: pane.pane_id.clone(),
                    tmux_target: pane.target.clone(),
                    agent_pid: pid,
                    updated_at: mtime(&path),
                    transcript_path: path,
                    config_dir: origin.config.into(),
                    host: origin.host.into(),
                    ..Default::default()
                });
            }
            if missing.is_empty() {
                break;
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_named_agent_gets_rows_from_its_events() {
        let mut events = Events::default();
        for (agent, id, end) in [("codex", "a", 100), ("pi", "b", 200), ("helper", "c", 300)] {
            let record = json!({"ts":10,"agent":agent,"session":id,"event":"SessionStart",
                "agent_pid":11,"cwd":"/work","title":"Fix the tests"});
            events.ingest_at(record.to_string().as_bytes(), "day", end);
        }
        let origin = Origin {
            host: "Local",
            hostname: "desk",
            ssh: "",
            config: "/config",
            profile: "codex",
        };
        let pane = Pane {
            pane_id: "%1".into(),
            pane_pid: 10,
            ..Default::default()
        };
        let process = Proc {
            pid: 11,
            ppid: 10,
            comm: "/opt/bin/codex".into(),
            ..Default::default()
        };
        let panes = Panes::from([("%1".into(), pane)]);
        let processes = Processes::from([(11, process)]);
        let rows = event_rows(CODEX, &origin, &panes, &processes, &events);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(
            (row.session_id.as_str(), row.runtime.as_str()),
            ("a", "codex")
        );
        assert_eq!(
            (row.profile.as_str(), row.title.as_str()),
            ("codex", "Fix the tests")
        );
        assert_eq!(
            (row.config_dir.as_str(), row.pane_id.as_str()),
            ("/config", "%1")
        );
        assert!(row.thread_verified && !row.named && !row.status_official);
    }

    #[test]
    fn a_pane_named_after_the_live_host_has_no_title() {
        let live = rc_troll_hooks::host::live().unwrap();
        let origin = |host| Origin {
            host,
            hostname: "first-name",
            ssh: "",
            profile: "claude",
            config: "/config",
        };
        let pane = |title: &str| Pane {
            title: title.into(),
            ..Default::default()
        };
        for title in [live.clone(), format!("{live}.local"), "first-name".into()] {
            assert_eq!(origin("Local").title(&pane(&title)), "");
        }
        assert_eq!(
            origin("Local").title(&pane("Fix the tests")),
            "Fix the tests"
        );
        assert_eq!(origin("office").title(&pane(&live)), live);
    }

    #[test]
    fn directory_fallback_does_not_claim_a_live_or_ended_thread() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sessions/2099/01/01");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("rollout-test.jsonl"),
            json!({"type":"session_meta","payload":{"id":"abc","cwd":"/work"}}).to_string(),
        )
        .unwrap();
        let index = Rollouts::read(temp.path());
        let origin = Origin {
            host: "Local",
            hostname: "desk",
            ssh: "",
            config: "/config",
            profile: "codex",
        };
        let pane = |id: &str, pid| Pane {
            pane_id: id.into(),
            pane_pid: pid,
            cwd: "/work".into(),
            ..Default::default()
        };
        let process = |pid| Proc {
            pid,
            ppid: pid - 1,
            comm: "codex".into(),
            ..Default::default()
        };
        let mut panes = Panes::from([("%2".into(), pane("%2", 20))]);
        let processes = Processes::from([(11, process(11)), (21, process(21))]);
        let mut events = Events::default();
        let fallback = |known: &[Session], panes: &Panes, events: &Events| {
            index.fallback(&origin, known, panes, &processes, events)
        };
        assert_eq!(fallback(&[], &panes, &events).len(), 1);
        events.ingest_at(
            br#"{"ts":100,"agent":"codex","session":"abc","event":"SessionEnd","agent_pid":21}"#,
            "day",
            100,
        );
        assert!(fallback(&[], &panes, &events).is_empty());
        let known = Session {
            session_id: "abc".into(),
            pane_id: "%1".into(),
            agent_pid: 11,
            ..Default::default()
        };
        assert!(fallback(std::slice::from_ref(&known), &panes, &Events::default()).is_empty());
        panes.insert("%1".into(), pane("%1", 10));
        assert!(fallback(&[], &panes, &Events::default()).is_empty());
        let known = Session {
            session_id: "other".into(),
            ..known
        };
        assert!(fallback(&[known], &panes, &Events::default()).is_empty());
    }
}

#[cfg(test)]
mod orphan_tests {
    use super::*;
    use serde_json::json;

    fn origin() -> Origin<'static> {
        Origin {
            host: "office",
            hostname: "laptop",
            ssh: "office",
            config: "/codex",
            profile: "codex",
        }
    }

    fn pane(id: &str, pid: i32, cwd: &str) -> Pane {
        Pane {
            pane_id: id.into(),
            pane_pid: pid,
            cwd: cwd.into(),
            target: format!("main:1.{id}"),
            ..Default::default()
        }
    }

    fn proc(pid: i32, ppid: i32, comm: &str, started: &str) -> Proc {
        Proc {
            pid,
            ppid,
            comm: comm.into(),
            started: started.into(),
            ..Default::default()
        }
    }

    fn events() -> Events {
        let mut events = Events::default();
        events.ingest_at(
            json!({"ts":100,"agent":"codex","session":"abc","event":"SessionStart",
                   "agent_pid":30,"cwd":"/work"})
            .to_string()
            .as_bytes(),
            "day",
            100,
        );
        events
    }

    #[test]
    fn a_codex_event_of_the_shared_daemon_uses_the_pane_codex_process() {
        let panes = Panes::from([("%2".into(), pane("%2", 20, "/work"))]);
        let procs = Processes::from([
            (20, proc(20, 1, "zsh", "long")),
            (21, proc(21, 20, "codex", "now")),
            (30, proc(30, 1, "codex", "daemon")),
            (40, proc(40, 1, "zsh", "long")),
            (41, proc(41, 40, "codex", "other")),
        ]);
        let rows = event_rows(CODEX, &origin(), &panes, &procs, &events());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pane_id, "%2");
        assert_eq!(rows[0].agent_pid, 21);
        assert_eq!(rows[0].process_started, "now");
        assert_eq!(rows[0].tmux_target, "main:1.%2");
    }

    #[test]
    fn two_codex_panes_in_one_folder_are_never_guessed() {
        let panes = Panes::from([
            ("%2".into(), pane("%2", 20, "/work")),
            ("%3".into(), pane("%3", 40, "/work")),
        ]);
        let procs = Processes::from([
            (20, proc(20, 1, "zsh", "long")),
            (21, proc(21, 20, "codex", "one")),
            (30, proc(30, 1, "codex", "daemon")),
            (40, proc(40, 1, "zsh", "long")),
            (41, proc(41, 40, "codex", "two")),
        ]);
        assert!(event_rows(CODEX, &origin(), &panes, &procs, &events()).is_empty());
    }
}
