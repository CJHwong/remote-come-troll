//! Join live processes to the tmux panes which own them. Metadata alone never opens a terminal target.
mod acknowledgements;
mod events;
mod profiles;
mod remote_profiles;
mod remotes;
mod scan;

use crate::{
    config::Config,
    terminal::{list_panes, process_table},
    transport::Host,
};
use events::{Event, Reader};
use remotes::Remote;
use scan::{Origin, Rollouts};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    ffi::CStr,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use time::{PrimitiveDateTime, macros::format_description};
use tokio::sync::Mutex;

#[derive(Clone, Default, Debug)]
pub struct Session {
    pub session_id: String,
    pub runtime: String,
    pub profile: String,
    pub title: String,
    pub status: String,
    pub status_detail: String,
    pub dot_state: String,
    pub needs_input: bool,
    pub status_official: bool,
    pub seen: String,
    pub cwd: String,
    pub pane_id: String,
    pub tmux_target: String,
    pub agent_pid: i32,
    pub transcript_path: String,
    pub started_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub config_dir: String,
    pub host: String,
    pub ssh: String,
    pub codex_thread_verified: bool,
}
impl Session {
    pub fn dot(&self) -> &str {
        if !self.dot_state.is_empty() {
            return &self.dot_state;
        }
        match self.status.as_str() {
            "needs_you" => "attention",
            "busy" => "working",
            "idle" => "ready",
            _ => "unknown",
        }
    }
    pub fn public(&self) -> Value {
        json!({"id":self.session_id,"runtime":self.runtime,"profile":self.profile,"title":self.title,
            "status":self.status,"statusDetail":self.status_detail,"dotState":self.dot(),"needsInput":self.needs_input,"cwd":self.cwd,"paneId":self.pane_id,
            "tmuxTarget":self.tmux_target,"startedAt":self.started_at,"updatedAt":self.updated_at,
            "hasTranscript":!self.transcript_path.is_empty(),"host":self.host})
    }
}
#[derive(Default)]
struct Local {
    reader: Reader,
    checked: Option<Instant>,
    scanned: Option<Instant>,
    rows: Vec<Session>,
    error: String,
    receipts: acknowledgements::Receipts,
    rollouts: HashMap<PathBuf, (Instant, Rollouts)>,
}
pub(crate) fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

#[derive(Clone)]
pub struct Discovery {
    config: Arc<Config>,
    hostname: Arc<str>,
    local: Arc<Mutex<Local>>,
    remotes: Vec<Arc<Remote>>,
    ttl: Duration,
}
impl Discovery {
    pub fn new(config: Config) -> Self {
        let ttl = Duration::from_secs_f64(config.agents.discovery_ttl);
        let remotes = config
            .remote
            .iter()
            .cloned()
            .map(|r| Remote::new(r, config.agents.agentstat_dir.clone(), ttl))
            .collect();
        Self {
            config: Arc::new(config),
            hostname: hostname().into(),
            local: Arc::default(),
            remotes,
            ttl,
        }
    }
    pub fn reconfigured(&self, next: &Config) -> Self {
        let local_changed = self.config.agents.claude_bin != next.agents.claude_bin
            || self.config.agents.claude_config_dirs != next.agents.claude_config_dirs
            || self.config.agents.codex_home != next.agents.codex_home
            || self.config.agents.agentstat_dir != next.agents.agentstat_dir
            || self.config.agents.infer_codex_home != next.agents.infer_codex_home
            || self.config.agents.infer_claude_profiles != next.agents.infer_claude_profiles;
        let ttl = Duration::from_secs_f64(next.agents.discovery_ttl);
        let remotes = next
            .remote
            .iter()
            .map(|config| {
                let existing = self.remotes.iter().find(|r| {
                    r.config == *config
                        && ttl == self.ttl
                        && self.config.agents.agentstat_dir == next.agents.agentstat_dir
                });
                existing.cloned().unwrap_or_else(|| {
                    Remote::new(config.clone(), next.agents.agentstat_dir.clone(), ttl)
                })
            })
            .collect();
        Self {
            config: Arc::new(next.clone()),
            hostname: self.hostname.clone(),
            local: if local_changed {
                Arc::default()
            } else {
                self.local.clone()
            },
            remotes,
            ttl,
        }
    }
    pub async fn sessions(&self, force: bool) -> Vec<Session> {
        let mut rows = self.local_rows(force).await;
        for remote in &self.remotes {
            rows.extend(remote.rows(force).await);
        }
        merge(rows)
    }
    pub async fn find(&self, id: &str, force: bool) -> Option<Session> {
        self.sessions(force)
            .await
            .into_iter()
            .find(|s| s.session_id == id)
    }
    async fn local_rows(&self, force: bool) -> Vec<Session> {
        let mut local = self.local.lock().await;
        if force
            || local
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            local
                .reader
                .read(&self.config.agents.agentstat_dir, &self.hostname);
            local.checked = Some(Instant::now());
        }
        if force || local.scanned.is_none_or(|t| t.elapsed() >= self.ttl) {
            let host = Host::local();
            let (panes, procs) = tokio::join!(list_panes(&host, "tmux"), process_table(&host));
            match (panes, procs) {
                (Ok(panes), Ok(procs)) => {
                    local.error.clear();
                    local.rows = self.local_scan(&mut local, &panes, &procs).await;
                }
                (Err(e), _) | (_, Err(e)) => {
                    local.error = e;
                    local.rows.clear();
                }
            }
            local.scanned = Some(Instant::now());
        }
        let mut rows = local.rows.clone();
        local.receipts.refresh();
        let now = now_secs();
        for s in &mut rows {
            if let Some(e) = local.reader.events.latest.get(&s.session_id) {
                overlay(s, e, now, &local.receipts, &self.hostname);
            }
        }
        rows
    }
    async fn local_scan(
        &self,
        local: &mut Local,
        panes: &scan::Panes,
        procs: &scan::Processes,
    ) -> Vec<Session> {
        if panes.is_empty() || procs.is_empty() {
            return vec![];
        }
        let config = &self.config.agents;
        let events = &local.reader.events;
        let claude_hints = profiles::session_homes("claude", events, panes, procs);
        let homes = profiles::local_homes(
            "claude",
            &config.claude_config_dirs,
            config.infer_claude_profiles,
            &claude_hints,
            events,
        );
        let registries: Vec<_> = homes.iter().map(|p| (p, scan::local_registry(p))).collect();
        let all: Vec<_> = registries
            .iter()
            .flat_map(|(_, v)| v.iter().cloned())
            .collect();
        let official_needed = scan::missing_claude(panes, procs, &all, events);
        let mut rows = Vec::new();
        for (path, registry) in registries {
            let profile = profiles::profile_name(path);
            let dir = path.to_string_lossy();
            let official = if official_needed {
                scan::official(&Host::local(), &config.claude_bin, &dir)
                    .await
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let origin = Origin {
                host: "Local",
                hostname: &self.hostname,
                ssh: "",
                config: &dir,
                profile,
            };
            rows.extend(scan::claude_rows(
                &origin, panes, procs, &registry, &official,
            ));
        }
        let mut rows = profiles::select_claude(rows, events);
        let home = config.codex_home.to_string_lossy();
        let origin = Origin {
            host: "Local",
            hostname: &self.hostname,
            ssh: "",
            config: &home,
            profile: "codex",
        };
        let mut codex = scan::codex_rows(&origin, panes, procs, events);
        let hints = profiles::session_homes("codex", events, panes, procs);
        let homes = profiles::local_homes(
            "codex",
            std::slice::from_ref(&config.codex_home),
            config.infer_codex_home,
            &hints,
            events,
        );
        local.rollouts.retain(|p, _| homes.contains(p));
        for path in &homes {
            if local.rollouts.get(path).is_none_or(|(t, i)| {
                t.elapsed() > Duration::from_secs(5) && i.outdated(path, &codex)
            }) {
                local
                    .rollouts
                    .insert(path.clone(), (Instant::now(), Rollouts::read(path)));
            }
        }
        for row in &mut codex {
            let mut candidates = homes.iter().collect::<Vec<_>>();
            candidates.sort_by_key(|p| !profiles::prefer_home(row, events, p));
            for path in candidates {
                let index = &local.rollouts[path].1;
                let hinted = events
                    .latest
                    .get(&row.session_id)
                    .map(|e| e.transcript_path.as_str())
                    .unwrap_or("");
                let location = if !hinted.is_empty()
                    && profiles::verified_rollout(path, Path::new(hinted), &row.session_id)
                {
                    hinted.to_owned()
                } else {
                    let located = index.path(&row.session_id);
                    if located.is_empty()
                        || !profiles::verified_rollout(path, Path::new(&located), &row.session_id)
                    {
                        continue;
                    }
                    located
                };
                row.transcript_path = location;
                row.config_dir = path.to_string_lossy().into_owned();
                if events.title(&row.session_id).is_empty()
                    && let Some(title) = index.titles.get(&row.session_id)
                {
                    row.title.clone_from(title);
                }
                break;
            }
        }
        for path in &homes {
            let dir = path.to_string_lossy();
            let origin = Origin {
                config: &dir,
                ..origin
            };
            codex.extend(
                local.rollouts[path]
                    .1
                    .fallback(&origin, &codex, panes, procs),
            );
        }
        scan::complete_codex_titles(&mut codex);
        rows.extend(codex);
        rows
    }
    pub async fn diagnostics(&self) -> Value {
        let mut errors = serde_json::Map::new();
        let mut loading = Vec::new();
        for remote in &self.remotes {
            let (error, in_flight) = remote.info();
            if !error.is_empty() {
                errors.insert(remote.config.name.clone(), Value::String(error));
            }
            if in_flight {
                loading.push(&remote.config.name);
            }
        }
        let available = crate::transport::local_program("tmux").is_some();
        json!({"discoveryError":self.local.lock().await.error,"tmuxAvailable":available,"remoteErrors":errors,"remoteLoading":loading})
    }
    pub async fn confirms_codex_thread(&self, s: &Session) -> bool {
        if !s.codex_thread_verified {
            return false;
        }
        let (host, events) = if s.host == "Local" {
            let mut local = self.local.lock().await;
            local
                .reader
                .read(&self.config.agents.agentstat_dir, &self.hostname);
            (Host::local(), local.reader.events.clone())
        } else {
            let Some(remote) = self.remotes.iter().find(|r| r.config.name == s.host) else {
                return false;
            };
            let Ok(events) = remote.fresh_events().await else {
                return false;
            };
            (Host::remote(&s.host, &remote.config.ssh), events)
        };
        let pid = s.agent_pid.to_string();
        let Ok(output) = host
            .run(
                &[
                    "env", "LC_ALL=C", "TZ=UTC", "ps", "-p", &pid, "-o", "lstart=",
                ],
                None,
                5,
            )
            .await
        else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let format = format_description!(
            "[weekday repr:short] [month repr:short] [day padding:none] [hour]:[minute]:[second] [year]"
        );
        let Ok(start) = PrimitiveDateTime::parse(&text, &format) else {
            return false;
        };
        let threads: HashSet<_> = events
            .latest
            .values()
            .filter(|e| {
                e.agent == "codex"
                    && e.pid == s.agent_pid
                    && !e.ended()
                    && e.pid_ts >= start.assume_utc().unix_timestamp() as f64
            })
            .map(|e| &e.id)
            .collect();
        threads.len() == 1 && threads.contains(&s.session_id)
    }
    pub async fn claude_waiting_for(&self, s: &Session) -> Result<String, String> {
        let rows = if s.host == "Local" {
            scan::official(
                &Host::local(),
                &self.config.agents.claude_bin,
                &s.config_dir,
            )
            .await?
        } else {
            let r = self
                .remotes
                .iter()
                .find(|r| r.config.name == s.host)
                .ok_or("The session's host is unavailable.")?;
            scan::official(
                &Host::remote(&s.host, &r.config.ssh),
                &r.config.claude_bin,
                &s.config_dir,
            )
            .await?
        };
        let row = rows.into_iter().find(|v| {
            string(v, "sessionId") == s.session_id && integer(v, "pid") == Some(s.agent_pid.into())
        });
        if let Some(row) = row {
            match string(&row, "status") {
                "busy" | "idle" => return Ok(String::new()),
                "waiting" if !string(&row, "waitingFor").is_empty() => {
                    return Ok(string(&row, "waitingFor").into());
                }
                _ => {}
            }
        }
        Err("Could not verify the current Claude session status.".into())
    }
}
fn merge(rows: Vec<Session>) -> Vec<Session> {
    let mut panes = HashMap::new();
    let mut threads = HashMap::new();
    for s in &rows {
        if s.codex_thread_verified {
            *panes
                .entry((s.host.clone(), s.pane_id.clone()))
                .or_insert(0) += 1;
        }
        if s.runtime == "codex" {
            *threads.entry(s.session_id.clone()).or_insert(0) += 1;
        }
    }
    let mut unique: HashMap<String, Session> = HashMap::new();
    for mut s in rows {
        if panes
            .get(&(s.host.clone(), s.pane_id.clone()))
            .is_some_and(|n| *n > 1)
            || threads.get(&s.session_id).is_some_and(|n| *n > 1)
        {
            s.codex_thread_verified = false;
        }
        if unique
            .get(&s.session_id)
            .is_none_or(|old| old.updated_at.unwrap_or(0) <= s.updated_at.unwrap_or(0))
        {
            unique.insert(s.session_id.clone(), s);
        }
    }
    let mut rows: Vec<_> = unique.into_values().collect();
    let rank = |status: &str| match status {
        "needs_you" => 0,
        "busy" => 1,
        "idle" => 2,
        "unknown" => 3,
        _ => 9,
    };
    rows.sort_by_cached_key(|s| {
        (
            rank(&s.status),
            std::cmp::Reverse(s.updated_at.unwrap_or(0)),
            s.title.to_lowercase(),
            s.session_id.clone(),
        )
    });
    rows
}
fn overlay(
    s: &mut Session,
    e: &Event,
    now: f64,
    receipts: &acknowledgements::Receipts,
    hostname: &str,
) {
    if e.agent != s.runtime || (e.pid > 0 && s.agent_pid > 0 && e.pid != s.agent_pid) {
        return;
    }
    let seen = events::marker_parts(&s.seen);
    let acknowledged = e.acknowledged(seen) || receipts.covers(hostname, e);
    let folded = e.state(now, seen);
    // A newer explicit CLI dialog still needs a real terminal answer.
    let newer_dialog = s.needs_input
        && s.status_official
        && s.updated_at
            .is_some_and(|ts| ts > (e.ts * 1000.) as i64 + 1500);
    if newer_dialog {
        return;
    }
    s.needs_input = e.needs_input();
    let dot = match folded {
        "working" => "working",
        "done" | "waiting" if !acknowledged => "attention",
        "done" | "waiting" | "idle" => "ready",
        "failed" => "failed",
        "interrupted" => "interrupted",
        "closed" => "closed",
        _ => return,
    };
    s.dot_state = dot.into();
    s.status = match dot {
        "working" => "busy",
        "attention" => "needs_you",
        "failed" if !acknowledged => "needs_you",
        _ => "idle",
    }
    .into();
    s.status_detail = if s.needs_input {
        e.input_detail()
    } else {
        match folded {
            "done" => "finished",
            "failed" => "failed",
            "interrupted" => "interrupted",
            "closed" => "closed",
            _ => "",
        }
    }
    .into();
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn string<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
fn integer(v: &Value, k: &str) -> Option<i64> {
    v[k].as_i64()
        .or_else(|| v[k].as_str().and_then(|s| s.parse().ok()))
}
fn children(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect()
}
fn hostname() -> String {
    let mut data = [0i8; 256];
    // SAFETY: data is writable and its length is passed to the call.
    if unsafe { libc::gethostname(data.as_mut_ptr(), 255) } != 0 {
        return "".into();
    }
    // SAFETY: gethostname wrote a null-terminated name into data.
    unsafe { CStr::from_ptr(data.as_ptr()) }
        .to_string_lossy()
        .trim_end_matches(".local")
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Pane, Proc};
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn stale_registry_targets_cannot_escape_the_agent_process_tree() {
        let panes = HashMap::from([
            (
                "%old".into(),
                Pane {
                    pane_id: "%old".into(),
                    pane_pid: 400,
                    ..Default::default()
                },
            ),
            (
                "%live".into(),
                Pane {
                    pane_id: "%live".into(),
                    pane_pid: 100,
                    title: "✳ task".into(),
                    ..Default::default()
                },
            ),
        ]);
        let procs = HashMap::from([
            (
                200,
                Proc {
                    pid: 200,
                    ppid: 100,
                    stat: "S".into(),
                    comm: "/bin/claude".into(),
                },
            ),
            (
                300,
                Proc {
                    pid: 300,
                    ppid: 1,
                    stat: "S".into(),
                    comm: "/bin/claude".into(),
                },
            ),
            (
                203,
                Proc {
                    pid: 203,
                    ppid: 100,
                    stat: "Z".into(),
                    comm: "/bin/claude".into(),
                },
            ),
        ]);
        let registry = vec![
            json!({"sessionId":"one","pid":200,"tmux":"work.%old","status":"idle"}),
            json!({"sessionId":"outside","pid":300}),
            json!({"sessionId":"dead","pid":203}),
        ];
        assert!(!scan::missing_claude(
            &panes,
            &procs,
            &registry,
            &events::Events::default()
        ));
        let origin = Origin {
            host: "host",
            hostname: "host",
            ssh: "host",
            profile: "claude",
            config: "~/.claude",
        };
        let rows = scan::claude_rows(&origin, &panes, &procs, &registry, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pane_id, "%live");
        assert_eq!(rows[0].title, "task");
    }
    #[test]
    fn replay_waits_for_newline_and_keeps_the_latest_named_event() {
        let root =
            std::env::temp_dir().join(format!("rc-troll-events-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let path = root.join("test.jsonl");
        let mut f = fs::File::create(&path).unwrap();
        writeln!(f,"{}",json!({"session":"a","agent":"codex","event":"SessionStart","ts":10,"title":"named","agent_pid":20})).unwrap();
        write!(f,"{}",json!({"session":"a","agent":"codex","event":"PermissionRequest","ts":11,"agent_pid":20})).unwrap();
        let mut r = Reader::default();
        r.read(&root, "test");
        assert_eq!(r.events.latest["a"].kind, "SessionStart");
        writeln!(f).unwrap();
        r.read(&root, "test");
        assert_eq!(r.events.title("a"), "named");
        let mut row = Session {
            runtime: "codex".into(),
            status: "busy".into(),
            status_official: true,
            updated_at: Some(11010),
            ..Default::default()
        };
        let receipts = acknowledgements::Receipts::default();
        overlay(&mut row, &r.events.latest["a"], 11., &receipts, "test");
        assert_eq!(row.dot(), "attention");
        assert!(row.needs_input);
        row.seen = format!(
            "{}:{}",
            path.file_name().unwrap().to_string_lossy(),
            f.metadata().unwrap().len()
        );
        overlay(&mut row, &r.events.latest["a"], 11., &receipts, "test");
        assert_eq!(row.dot(), "ready");
        assert!(row.needs_input);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn duplicate_thread_and_pane_claims_keep_rows_but_disable_delivery() {
        let row = Session {
            runtime: "codex".into(),
            session_id: "a".into(),
            host: "Local".into(),
            pane_id: "%0".into(),
            codex_thread_verified: true,
            ..Default::default()
        };
        let other = Session {
            session_id: "b".into(),
            ..row.clone()
        };
        let remote = Session {
            host: "office".into(),
            updated_at: Some(100),
            ..row.clone()
        };
        let result = merge(vec![row, other, remote]);
        assert_eq!(result.len(), 2);
        assert!(result.iter().all(|s| !s.codex_thread_verified));
        assert_eq!(
            result.iter().find(|s| s.session_id == "a").unwrap().host,
            "office"
        );
    }
}
