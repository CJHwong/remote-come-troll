//! Join live processes to the tmux panes which own them. Metadata alone never opens a terminal target.
mod board;
pub(crate) mod retention;
use board::Board;
pub use retention::checkpoint;
mod events;
mod pi;
mod profiles;
mod remote_profiles;
mod remotes;
mod scan;

use crate::{
    config::Config,
    terminal::{list_panes, mark_seen, process_table},
    transport::Host,
};
use events::{Event, Reader};
use rc_troll_agents::CODEX;
use remotes::Remote;
use scan::Origin;
pub(crate) use scan::Rollouts;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use time::{PrimitiveDateTime, macros::format_description};
use tokio::sync::{Mutex, watch};

pub use rc_troll_session::LiveRow as Session;

const MARK_AGAIN: Duration = Duration::from_secs(30);

/// The outcome of looking up one session id, optionally on one host.
pub enum Lookup {
    Found(Box<Session>),
    Missing,
    /// More than one row has this id on the named host, or on any host when the
    /// caller named none. An operation never guesses (rule 12).
    Ambiguous,
}
impl Lookup {
    fn among(rows: &[Session], id: &str, host: Option<&str>) -> Self {
        if let Some(row) = select_row(rows, id, host) {
            return Self::Found(Box::new(row.clone()));
        }
        let host = host.filter(|h| !h.is_empty());
        let matching = rows
            .iter()
            .filter(|s| s.session_id == id && host.is_none_or(|h| s.host == h))
            .count();
        if matching > 1 {
            Self::Ambiguous
        } else {
            Self::Missing
        }
    }
}

/// The one row for `id` on `host`. An empty host counts as no host. Without a host, an id
/// that two machines share selects nothing, so an operation never guesses a machine.
pub fn select_row<'a>(rows: &'a [Session], id: &str, host: Option<&str>) -> Option<&'a Session> {
    let host = host.filter(|h| !h.is_empty());
    let mut matching = rows
        .iter()
        .filter(|s| s.session_id == id && host.is_none_or(|h| s.host == h));
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

/// Which rows a caller gets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    /// The rows of the console: every session that a tmux pane shows.
    Tmux,
    /// The same with the rows that the user hid. To hide a row changes only what the user
    /// sees. The session is live, and other agents can still reach it.
    Agents,
}

/// Which machines to look at now. The rows of the others can be some seconds old.
#[derive(Clone, Copy)]
enum Fresh<'a> {
    None,
    All,
    Host(&'a str),
}
impl Fresh<'_> {
    fn covers(self, host: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Host(name) => name == host,
        }
    }
}
impl From<bool> for Fresh<'_> {
    fn from(force: bool) -> Self {
        if force { Self::All } else { Self::None }
    }
}

type RolloutCache = HashMap<PathBuf, (Instant, Rollouts)>;
/// What the last scans read from the files of the agents.
#[derive(Default)]
struct ScanCache {
    rollouts: RolloutCache,
    pi: pi::Headers,
}
#[derive(Default)]
struct Local {
    reader: Reader,
    scanned: Option<Instant>,
    rows: Vec<Session>,
    error: String,
    rollouts: Arc<Mutex<ScanCache>>,
}
pub(crate) fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

/// By machine and pane.
type Marked = HashMap<(String, String), (rc_troll_session::Position, Instant)>;

#[derive(Clone)]
pub struct Discovery {
    config: Arc<Config>,
    hostname: Arc<str>,
    board: Board,
    writable: bool,
    /// The last marker sent to each pane, and when.
    marked: Arc<std::sync::Mutex<Marked>>,
    local: Arc<Mutex<Local>>,
    changes: watch::Sender<()>,
    remotes: Vec<Arc<Remote>>,
    ttl: Duration,
}
impl Discovery {
    #[cfg(test)]
    pub fn new(config: Config) -> Self {
        Self::open(config, false)
    }
    pub fn open(config: Config, writable: bool) -> Self {
        Self::with_changes(config, writable, watch::channel(()).0)
    }
    pub fn hostname(&self) -> &str {
        &self.hostname
    }
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }
    fn with_changes(config: Config, writable: bool, changes: watch::Sender<()>) -> Self {
        let board = Board::new(&config.agents.state_dir, writable);
        let state = &config.agents.state_dir;
        let hostname = if writable {
            rc_troll_hooks::host::fix(state).unwrap_or_default()
        } else {
            hostname(state)
        };
        let ttl = Duration::from_secs_f64(config.agents.discovery_ttl);
        let remotes = config
            .remote
            .iter()
            .cloned()
            .map(|r| {
                Remote::new(
                    r,
                    config.agents.state_dir.clone(),
                    ttl,
                    board.clone(),
                    changes.clone(),
                )
            })
            .collect();
        Self {
            config: Arc::new(config),
            hostname: hostname.into(),
            board,
            writable,
            marked: Arc::default(),
            local: Arc::default(),
            changes,
            remotes,
            ttl,
        }
    }
    pub fn reconfigured(&self, next: &Config) -> Self {
        if self.config.agents.state_dir != next.agents.state_dir {
            return Self::with_changes(next.clone(), self.writable, self.changes.clone());
        }
        let local_changed = self.config.agents.claude_bin != next.agents.claude_bin
            || self.config.agents.claude_config_dirs != next.agents.claude_config_dirs
            || self.config.agents.codex_home != next.agents.codex_home
            || self.config.agents.state_dir != next.agents.state_dir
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
                        && self.config.agents.state_dir == next.agents.state_dir
                });
                existing.cloned().unwrap_or_else(|| {
                    Remote::new(
                        config.clone(),
                        next.agents.state_dir.clone(),
                        ttl,
                        self.board.clone(),
                        self.changes.clone(),
                    )
                })
            })
            .collect();
        Self {
            config: Arc::new(next.clone()),
            hostname: self.hostname.clone(),
            board: self.board.clone(),
            writable: self.writable,
            marked: self.marked.clone(),
            changes: self.changes.clone(),
            local: if local_changed {
                Arc::default()
            } else {
                self.local.clone()
            },
            remotes,
            ttl,
        }
    }
    async fn sessions(&self, fresh: Fresh<'_>) -> Vec<Session> {
        let mut rows = self.local_rows(fresh.covers("Local")).await;
        for remote in &self.remotes {
            rows.extend(remote.rows(fresh.covers(&remote.config.name)).await);
        }
        self.board.apply_events(&mut rows);
        merge(rows)
    }
    pub async fn view(&self, force: bool) -> Vec<Session> {
        self.view_for(force.into(), Scope::All).await
    }
    /// Every live row on one machine, scanned now. A new session uses this to
    /// pick the tmux session that already holds the most agent sessions.
    pub async fn host_view(&self, host: &str) -> Vec<Session> {
        self.view_for(Fresh::Host(host), Scope::All).await
    }
    pub async fn console_view(&self) -> Vec<Session> {
        self.view_for(Fresh::None, Scope::Tmux).await
    }
    pub async fn agents_view(&self) -> Vec<Session> {
        self.view_for(Fresh::None, Scope::Agents).await
    }
    async fn view_for(&self, fresh: Fresh<'_>, scope: Scope) -> Vec<Session> {
        let rows = self.sessions(fresh).await;
        let mut hosts = std::collections::BTreeMap::from([("Local".into(), "connected".into())]);
        for remote in &self.remotes {
            let (error, loading) = remote.info();
            let status = if loading {
                "catching up"
            } else if error.is_empty() {
                "connected"
            } else {
                "offline"
            };
            hosts.insert(remote.config.name.clone(), status.to_owned());
        }
        let rows = self.board.select(rows, hosts, scope);
        if self.writable {
            self.mark_panes(&rows);
        }
        rows
    }

    /// Tell tmux about each row that was cleared in the menu or the web console, so the
    /// sidebar on that machine clears it too. The next scan reads the marker back. A failed
    /// write is tried again later, because the clear itself is already saved here.
    fn mark_panes(&self, rows: &[Session]) {
        let mut marked = self.marked.lock().unwrap_or_else(|p| p.into_inner());
        marked.retain(|_, (_, sent)| sent.elapsed() < MARK_AGAIN);
        for row in rows.iter().filter(|row| row.connection == "connected") {
            let Some(ask) = row.unmarked() else {
                continue;
            };
            let Some((host, binary)) = self.tmux_of(&row.host) else {
                continue;
            };
            let key = (row.host.clone(), row.pane_id.clone());
            if marked.get(&key).is_some_and(|(sent, _)| sent == ask) {
                continue;
            }
            marked.insert(key, (ask.clone(), Instant::now()));
            let marker = format!("{}:{}", ask.file, ask.offset);
            let pane = row.pane_id.clone();
            tokio::spawn(async move {
                if let Err(error) = mark_seen(&host, &binary, &pane, &marker).await {
                    tracing::warn!(%error, "cannot mark a cleared row in tmux");
                }
            });
        }
    }

    fn tmux_of(&self, host: &str) -> Option<(Host, String)> {
        if host == "Local" {
            return Some((Host::local(), "tmux".into()));
        }
        let remote = self.remotes.iter().find(|r| r.config.name == host)?;
        let target = Host::remote(host, &remote.config.ssh);
        Some((target, remote.config.tmux_bin.clone()))
    }

    pub fn mark(&self, action: rc_troll_session::Action) -> std::io::Result<()> {
        self.board.mark(action)
    }

    /// Clear a row from the web console, up to what the page showed. The native panel does
    /// not poll, so wake it to show the same state.
    pub fn acknowledge(
        &self,
        row: &Session,
        shown: rc_troll_session::Receipt,
    ) -> std::io::Result<()> {
        let receipt = shown.limited_to(&row.receipt());
        self.mark(rc_troll_session::Action::Ack(
            format!("{}/{}", row.host, row.session_id),
            receipt.at,
            receipt.position,
        ))?;
        self.changes.send_replace(());
        Ok(())
    }

    /// The user must act in this session, so its row comes back if they hid it.
    pub fn show(&self, host: &str, id: &str) -> std::io::Result<()> {
        self.mark(rc_troll_session::Action::Show(format!("{host}/{id}")))?;
        self.changes.send_replace(());
        Ok(())
    }

    /// Find the row the panel shows, on `host` when one is named. The view applies the same
    /// merge and connection status the panel uses. With `Scope::Tmux`, an operation cannot
    /// bind to a row the user is not looking at, and a cached offline row stays marked.
    pub async fn lookup(&self, id: &str, host: Option<&str>, scope: Scope) -> Lookup {
        let rows = self.view_for(Fresh::None, scope).await;
        Lookup::among(&rows, id, host)
    }
    /// Look at this one machine now. After an error, nobody knows whether the session lives.
    pub async fn look_now(&self, id: &str, host: &str, scope: Scope) -> Result<Lookup, String> {
        let rows = self.view_for(Fresh::Host(host), scope).await;
        let found = Lookup::among(&rows, id, Some(host));
        match self.trouble(host).await {
            Some(error) if matches!(found, Lookup::Missing) => Err(error),
            _ => Ok(found),
        }
    }
    /// Look at this one machine now for the row that owns `pane`. A new tmux session has
    /// no session id yet, so the pane is the only identity that the server knows.
    pub async fn pane_now(&self, host: &str, pane: &str) -> Result<Option<Session>, String> {
        let rows = self.view_for(Fresh::Host(host), Scope::Tmux).await;
        if let Some(found) = rows
            .into_iter()
            .find(|row| row.host == host && row.pane_id == pane)
        {
            return Ok(Some(found));
        }
        match self.trouble(host).await {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
    /// Why the last look at this machine failed.
    async fn trouble(&self, host: &str) -> Option<String> {
        let error = if host == "Local" {
            self.local.lock().await.error.clone()
        } else {
            let remote = self.remotes.iter().find(|r| r.config.name == host)?;
            remote.info().0
        };
        (!error.is_empty()).then_some(error)
    }
    /// Test seam: fixed scan results for this machine and for each named remote. Everything
    /// after the scan (event overlay, checkpoint, merge, view) still runs for real.
    #[cfg(test)]
    pub(crate) async fn seed(&self, local: Vec<Session>, remote: &[(&str, Vec<Session>)]) {
        let mut state = self.local.lock().await;
        state.scanned = Some(Instant::now());
        state.rows = local;
        drop(state);
        for (name, rows) in remote {
            let source = self
                .remotes
                .iter()
                .find(|r| r.config.name == *name)
                .unwrap();
            source.seed(rows.clone());
        }
    }
    async fn local_rows(&self, force: bool) -> Vec<Session> {
        let mut local = self.local.lock().await;
        self.board.read(
            &mut local.reader,
            &self.config.agents.state_dir,
            &self.hostname,
            "Local",
        );
        // Read new records on every wakeup. Only the expensive process and
        // profile scan observes the TTL. Its lock never gates an event read.
        let scans = local.rollouts.clone();
        if force || local.scanned.is_none() {
            drop(local);
            let mut cache = scans.lock().await;
            if force || self.local.lock().await.scanned.is_none() {
                self.refresh_local(&mut cache).await;
            }
            return self.local.lock().await.rows.clone();
        }
        if local.scanned.is_some_and(|t| t.elapsed() >= self.ttl)
            && let Ok(mut cache) = scans.try_lock_owned()
        {
            let discovery = self.clone();
            tokio::spawn(async move {
                discovery.refresh_local(&mut cache).await;
                discovery.changes.send_replace(());
            });
        }
        local.rows.clone()
    }
    async fn refresh_local(&self, cache: &mut ScanCache) {
        let host = Host::local();
        let (panes, procs) = tokio::join!(list_panes(&host, "tmux"), process_table(&host));
        let (rows, error) = match (panes, procs) {
            (Ok(panes), Ok(procs)) => {
                self.board.processes("Local", &procs);
                let events = self.local.lock().await.reader.events.clone();
                (
                    self.local_scan(cache, &events, &panes, &procs).await,
                    String::new(),
                )
            }
            (Err(e), _) | (_, Err(e)) => (vec![], e),
        };
        let mut local = self.local.lock().await;
        local.rows = rows;
        local.error = error;
        local.scanned = Some(Instant::now());
    }
    async fn local_scan(
        &self,
        cache: &mut ScanCache,
        events: &events::Events,
        panes: &scan::Panes,
        procs: &scan::Processes,
    ) -> Vec<Session> {
        if panes.is_empty() || procs.is_empty() {
            return vec![];
        }
        let ScanCache { rollouts, pi } = cache;
        let config = &self.config.agents;
        let claude_hints = profiles::session_homes("claude", events, panes, procs);
        let homes = profiles::local_homes(
            "claude",
            &config.claude_config_dirs,
            config.infer_claude_profiles,
            &claude_hints,
            events,
        );
        let read_at = (now_secs() * 1000.) as i64;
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
        scan::stamp(&mut rows, read_at);
        let mut rows = profiles::select_claude(rows, events);
        let home = config.codex_home.to_string_lossy();
        let origin = Origin {
            host: "Local",
            hostname: &self.hostname,
            ssh: "",
            config: &home,
            profile: "codex",
        };
        let mut codex = scan::event_rows(CODEX, &origin, panes, procs, events);
        let hints = profiles::session_homes("codex", events, panes, procs);
        let homes = profiles::local_homes(
            "codex",
            std::slice::from_ref(&config.codex_home),
            config.infer_codex_home,
            &hints,
            events,
        );
        rollouts.retain(|p, _| homes.contains(p));
        for path in &homes {
            if rollouts.get(path).is_none_or(|(t, i)| {
                t.elapsed() > Duration::from_secs(5) && i.outdated(path, &codex)
            }) {
                rollouts.insert(path.clone(), (Instant::now(), Rollouts::read(path)));
            }
        }
        for row in &mut codex {
            let mut candidates = homes.iter().collect::<Vec<_>>();
            candidates.sort_by_key(|p| !profiles::prefer_home(row, events, p));
            for path in candidates {
                let index = &rollouts[path].1;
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
                // Each /rename adds to the index at once. The hooks copy it at the next event.
                if let Some(title) = index.titles.get(&row.session_id) {
                    row.title.clone_from(title);
                    row.named = true;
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
                rollouts[path]
                    .1
                    .fallback(&origin, &codex, panes, procs, events),
            );
        }
        scan::complete_titles(&mut codex);
        rows.extend(codex);
        rows.extend(pi::local_rows(&self.hostname, pi, events, panes, procs));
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
        let hosts: Vec<String> = ["Local"]
            .into_iter()
            .map(str::to_owned)
            .chain(self.remotes.iter().map(|remote| remote.config.name.clone()))
            .collect();
        json!({"discoveryError":self.local.lock().await.error,"tmuxAvailable":available,"remoteErrors":errors,"remoteLoading":loading,"hosts":hosts})
    }
    pub async fn confirms_thread(&self, s: &Session) -> bool {
        if !s.thread_verified {
            return false;
        }
        let (host, events) = if s.host == "Local" {
            let mut local = self.local.lock().await;
            self.board.read(
                &mut local.reader,
                &self.config.agents.state_dir,
                &self.hostname,
                "Local",
            );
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
        let Some(agent) = rc_troll_agents::find(&s.runtime) else {
            return false;
        };
        let started = start.assume_utc().unix_timestamp() as f64;
        let same_folder = |cwd: &str| cwd.trim_end_matches('/') == s.cwd.trim_end_matches('/');
        let threads: HashSet<_> = scan::live_threads(agent, &events)
            .filter(|e| {
                e.pid_ts >= started
                    && (e.pid == s.agent_pid
                        || (e.tmux.is_empty() && e.id == s.session_id && same_folder(&e.cwd)))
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
/// One row per (host, runtime, session id). Two observations of one session keep the newest.
/// The same id on two machines, or under two runtimes, is two sessions (rule 12).
fn merge(rows: Vec<Session>) -> Vec<Session> {
    let mut panes = HashMap::new();
    let mut threads = HashMap::new();
    for s in &rows {
        if s.thread_verified {
            *panes
                .entry((s.host.clone(), s.pane_id.clone()))
                .or_insert(0) += 1;
        }
        *threads
            .entry((s.host.clone(), s.runtime.clone(), s.session_id.clone()))
            .or_insert(0) += 1;
    }
    let mut unique: HashMap<(String, String, String), Session> = HashMap::new();
    for mut s in rows {
        let key = (s.host.clone(), s.runtime.clone(), s.session_id.clone());
        if panes
            .get(&(s.host.clone(), s.pane_id.clone()))
            .is_some_and(|n| *n > 1)
            || threads[&key] > 1
        {
            s.thread_verified = false;
        }
        if unique
            .get(&key)
            .is_none_or(|old| old.updated_at.unwrap_or(0) <= s.updated_at.unwrap_or(0))
        {
            unique.insert(key, s);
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
            s.host.clone(),
            s.runtime.clone(),
        )
    });
    rows
}
fn overlay(s: &mut Session, e: &Event, now: f64) {
    if !s.matches_event(&e.session) {
        return;
    }
    s.updated_at = s
        .activity_ms()
        .max(Some(e.session.last.saturating_mul(1000)));
    let seen = events::marker_parts(&s.seen);
    let acknowledged = e.acknowledged(seen);
    let folded = e.state(now, seen);
    // Registry status timestamps are milliseconds. Ignore transcript file
    // mtimes, which can advance without any change of phase.
    if s.superseded(&e.session) {
        return;
    }
    // Later than the log, Claude Code still says idle. So no subagent works either.
    let folded = match (s.newer_status_than(e.session.phase_time()), acknowledged) {
        (false, _) => folded,
        (true, true) => "idle",
        (true, false) => "done",
    };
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
/// Whether a session ID can stand in a path. `pi --session-id` also takes a dot inside it.
pub(crate) fn valid_id(id: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
    !id.is_empty() && !id.starts_with('.') && id.bytes().all(plain)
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
/// The name of this machine in the state folder. It is empty when the system has none.
pub fn hostname(state: &Path) -> String {
    rc_troll_hooks::host::read(state).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Pane, Proc};
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn a_session_id_can_stand_in_a_path() {
        for id in ["1f0c-22", "made_up", "release-1.2", "a..b"] {
            assert!(valid_id(id), "{id}");
        }
        for id in ["", ".", "..", ".git", "a/b", "a b", "a%2e", "名"] {
            assert!(!valid_id(id), "{id}");
        }
    }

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
                    started: String::new(),
                    start_epoch: None,
                    pid: 200,
                    ppid: 100,
                    stat: "S".into(),
                    comm: "/bin/claude".into(),
                },
            ),
            (
                300,
                Proc {
                    started: String::new(),
                    start_epoch: None,
                    pid: 300,
                    ppid: 1,
                    stat: "S".into(),
                    comm: "/bin/claude".into(),
                },
            ),
            (
                203,
                Proc {
                    started: String::new(),
                    start_epoch: None,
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
        // A title that the agent found gives way to the pane. A name from /rename does not.
        for (source, title, named) in [("auto", "task", false), ("user", "Chosen", true)] {
            let registry = [
                json!({"sessionId":"one","pid":200,"tmux":"work.%old","status":"idle",
                "name":"Chosen","nameSource":source}),
            ];
            let origin = Origin {
                host: "Local",
                ..origin
            };
            let rows = scan::claude_rows(&origin, &panes, &procs, &registry, &[]);
            assert_eq!((rows[0].title.as_str(), rows[0].named), (title, named));
        }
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
        let mut store = rc_troll_session::Store::default();
        r.read(&mut store, &root, "test", "Local").unwrap();
        assert_eq!(r.events.latest["a"].kind, "SessionStart");
        writeln!(f).unwrap();
        r.read(&mut store, &root, "test", "Local").unwrap();
        assert_eq!(r.events.title("a"), "named");
        let mut row = Session {
            runtime: "codex".into(),
            status: "busy".into(),
            status_official: true,
            updated_at: Some(11010),
            ..Default::default()
        };
        overlay(&mut row, &r.events.latest["a"], 11.);
        assert_eq!(row.dot(), "attention");
        assert!(row.needs_input);
        row.seen = format!(
            "{}:{}",
            path.file_name().unwrap().to_string_lossy(),
            f.metadata().unwrap().len()
        );
        overlay(&mut row, &r.events.latest["a"], 11.);
        assert_eq!(row.dot(), "ready");
        assert!(row.needs_input);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn fresh_registry_phase_wins_over_a_stale_hook() {
        let mut events = events::Events::default();
        events.ingest_at(
            br#"{"session":"x","ts":10,"event":"Stop","agent":"claude"}"#,
            "day",
            90,
        );
        let mut row = Session {
            status_official: true,
            runtime: "claude".into(),
            status: "busy".into(),
            status_updated_at: Some(14_000),
            ..Default::default()
        };
        overlay(&mut row, &events.latest["x"], 15.);
        assert_eq!(row.dot(), "working");
        row.status_updated_at = Some(9_000);
        overlay(&mut row, &events.latest["x"], 15.);
        assert_eq!(row.dot(), "attention");
    }
    #[test]
    fn duplicate_thread_and_pane_claims_keep_rows_but_disable_delivery() {
        let row = Session {
            runtime: "codex".into(),
            session_id: "a".into(),
            host: "Local".into(),
            pane_id: "%0".into(),
            thread_verified: true,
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
        // Two local rows claim pane %0, so neither may deliver. The office row is another
        // machine's session with the same id: it stays a separate row and keeps delivery.
        let result = merge(vec![row, other, remote]);
        assert_eq!(result.len(), 3);
        let on = |host: &str, id: &str| {
            result
                .iter()
                .find(|s| s.host == host && s.session_id == id)
                .unwrap()
        };
        assert!(!on("Local", "a").thread_verified);
        assert!(!on("Local", "b").thread_verified);
        assert!(on("office", "a").thread_verified);
    }
    #[test]
    fn merge_keeps_one_id_apart_by_host_and_runtime() {
        let base = Session {
            runtime: "claude".into(),
            session_id: "dup".into(),
            host: "Local".into(),
            updated_at: Some(10),
            ..Default::default()
        };
        let newer = Session {
            updated_at: Some(20),
            title: "newer".into(),
            ..base.clone()
        };
        let office = Session {
            host: "office".into(),
            ..base.clone()
        };
        let codex = Session {
            runtime: "codex".into(),
            ..base.clone()
        };
        let result = merge(vec![base, newer, office, codex]);
        // Two observations of Local/claude/dup collapse to the newest one.
        assert_eq!(result.len(), 3);
        let local: Vec<_> = result
            .iter()
            .filter(|s| s.host == "Local" && s.runtime == "claude")
            .collect();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].title, "newer");
        assert!(result.iter().any(|s| s.host == "office"));
        assert!(result.iter().any(|s| s.runtime == "codex"));
    }
}

#[cfg(test)]
mod freshness_tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn console_requires_a_scanned_pane_without_hiding_other_sessions_from_the_menu() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("hosts");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let d = Discovery::new(config);
        let mut log =
            fs::File::create(dir.join(format!("{}-2099-02-03.jsonl", d.hostname))).unwrap();
        for (id, pane) in [("direct", ""), ("stale", "%7"), ("verified", "%8")] {
            writeln!(
                log,
                "{}",
                json!({
                    "agent":"codex", "event":"Stop", "ts":now_secs() as i64,
                    "session":id, "title":id, "tmux":pane,
                })
            )
            .unwrap();
        }
        {
            let mut local = d.local.lock().await;
            local.scanned = Some(Instant::now());
            local.rows.push(Session {
                host: "Local".into(),
                session_id: "verified".into(),
                runtime: "codex".into(),
                agent_pid: 101,
                pane_id: "%7".into(),
                ..Default::default()
            });
        }
        let console = d.console_view().await;
        assert_eq!(console.len(), 1);
        assert_eq!(console[0].session_id, "verified");
        assert_eq!(console[0].pane_id, "%7");
        assert_eq!(console[0].dot(), "attention");
        assert_eq!(d.view(false).await.len(), 3);

        // The process can outlive its pane. Previous hook metadata must not
        // keep the thread in the console once its target disappears.
        d.local.lock().await.rows.clear();
        assert!(d.console_view().await.is_empty());
        assert_eq!(d.view(false).await.len(), 3);
    }

    /// `kill` and a full queue can lose the end of a session, and the pane of Pi still has one.
    #[tokio::test]
    async fn a_pane_is_confirmed_for_the_newest_session_of_pi_but_not_for_one_of_two_threads() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("hosts");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let d = Discovery::new(config);
        let mut log =
            fs::File::create(dir.join(format!("{}-2099-02-03.jsonl", d.hostname))).unwrap();
        let pid = std::process::id() as i32;
        let mut start = |agent: &str, id: &str| {
            let record = json!({"agent":agent,"event":"SessionStart","session":id,"agent_pid":pid,
                "ts":now_secs() as i64 + 1});
            writeln!(log, "{record}").unwrap();
        };
        let row = |runtime: &str, id: &str| Session {
            host: "Local".into(),
            session_id: id.into(),
            runtime: runtime.into(),
            agent_pid: pid,
            thread_verified: true,
            ..Default::default()
        };
        start("pi", "p-1");
        start("codex", "c-1");
        assert!(d.confirms_thread(&row("pi", "p-1")).await);
        assert!(d.confirms_thread(&row("codex", "c-1")).await);
        start("pi", "p-2");
        start("codex", "c-2");
        assert!(d.confirms_thread(&row("pi", "p-2")).await);
        assert!(!d.confirms_thread(&row("pi", "p-1")).await);
        assert!(!d.confirms_thread(&row("codex", "c-2")).await);
        assert!(!d.confirms_thread(&row("helper", "p-2")).await);
    }

    /// To hide a row is about the list of the user. The session still runs, so a task that
    /// another agent gave it must not end.
    #[tokio::test]
    async fn a_hidden_session_leaves_the_console_but_not_the_reach_of_agents() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let d = Discovery::open(config, true);
        let row = Session {
            host: "Local".into(),
            session_id: "s-22".into(),
            runtime: "claude".into(),
            agent_pid: 101,
            pane_id: "%7".into(),
            ..Default::default()
        };
        d.seed(vec![row], &[]).await;
        let hide = rc_troll_session::Action::Dismiss("Local/s-22".into(), now_secs() as i64, None);
        d.mark(hide).unwrap();
        assert!(d.console_view().await.is_empty());
        let person = d.lookup("s-22", Some("Local"), Scope::Tmux).await;
        assert!(matches!(person, Lookup::Missing));

        assert_eq!(d.agents_view().await.len(), 1);
        let agent = d.lookup("s-22", Some("Local"), Scope::Agents).await;
        assert!(matches!(agent, Lookup::Found(_)));

        d.show("Local", "s-22").unwrap();
        assert_eq!(d.console_view().await.len(), 1);
    }

    #[tokio::test]
    async fn local_hooks_bypass_the_scan_timer_and_a_running_scan() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("hosts");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let d = Discovery::new(config);
        let mut file =
            fs::File::create(dir.join(format!("{}-2099-02-03.jsonl", d.hostname))).unwrap();
        let scanned = Instant::now() - Duration::from_secs(60);
        let scan = {
            let mut local = d.local.lock().await;
            local.scanned = Some(scanned);
            local.rows = vec![Session {
                session_id: "active".into(),
                host: "Local".into(),
                agent_pid: 101,
                runtime: "codex".into(),
                status: "idle".into(),
                updated_at: Some(1000),
                ..Default::default()
            }];
            local.rollouts.clone().lock_owned().await
        };
        let record = |pid, kind: &str, ts| json!({"agent":"codex","agent_pid":pid,"event":kind,"ts":ts,"session":"active"});
        writeln!(file, "{}", record(101, "UserPromptSubmit", 50)).unwrap();
        let row = d.view(false).await.remove(0);
        assert_eq!(row.dot(), "working");
        assert_eq!(row.updated_at, Some(50_000));
        writeln!(file, "{}", record(101, "Stop", 51)).unwrap();
        assert_eq!(d.view(false).await[0].dot(), "attention");
        writeln!(file, "{}", record(101, "SessionEnd", 52)).unwrap();
        assert!(d.view(false).await.is_empty());
        writeln!(file, "{}", record(101, "SessionStart", 53)).unwrap();
        let resumed = d.view(false).await.remove(0);
        assert_eq!(resumed.dot(), "ready");
        assert_eq!(resumed.updated_at, Some(53_000));
        writeln!(file, "{}", record(12345, "SessionEnd", 54)).unwrap();
        assert_eq!(d.view(false).await[0].agent_pid, 101);
        assert_eq!(d.local.lock().await.scanned, Some(scanned));
        drop(scan);
    }

    #[test]
    fn a_late_reminder_does_not_restore_work_that_the_registry_says_finished() {
        let mut e = events::Events::default();
        e.ingest_at(
            br#"{"event":"PreToolUse","ts":10,"agent":"claude","session":"s"}"#,
            "day",
            100,
        );
        e.ingest_at(
            br#"{"event":"Notification","ts":200,"agent":"claude","session":"s"}"#,
            "day",
            150,
        );
        let mut row = Session {
            runtime: "claude".into(),
            status: "idle".into(),
            status_official: true,
            status_updated_at: Some(100000),
            ..Default::default()
        };
        overlay(&mut row, &e.latest["s"], 210.);
        assert_eq!(row.dot(), "ready");
        e.ingest_at(
            br#"{"event":"UserPromptSubmit","ts":210,"agent":"claude","session":"s"}"#,
            "day",
            200,
        );
        overlay(&mut row, &e.latest["s"], 211.);
        assert_eq!(row.dot(), "working");
        assert_eq!(row.updated_at, Some(210000));
    }

    /// A background agent asks at 90, and the main agent ends a whole turn at 100. The prompt is
    /// still on the screen, and the hooks never name it again.
    #[test]
    fn an_open_prompt_of_a_background_agent_survives_a_later_turn() {
        let mut e = events::Events::default();
        e.ingest_at(
            br#"{"event":"Stop","ts":100,"agent":"claude","session":"s","tasks":2}"#,
            "day",
            100,
        );
        let row = |official, read_at| {
            let mut row = Session {
                runtime: "claude".into(),
                status: "needs_you".into(),
                needs_input: true,
                status_detail: "permission prompt".into(),
                status_official: true,
                official: Some(official),
                status_updated_at: Some(90_000),
                status_read_at: Some(read_at),
                seen: "day:100".into(),
                ..Default::default()
            };
            overlay(&mut row, &e.latest["s"], 210.);
            row
        };
        use rc_troll_session::Official::{Busy, Waiting};
        let open = row(Waiting, 110_000);
        assert_eq!((open.dot(), open.needs_input), ("attention", true));
        assert_eq!(open.status_detail, "permission prompt");
        assert_eq!(
            row(Waiting, 95_000).dot(),
            "attention",
            "no gap at the end of the turn"
        );
        assert_eq!(row(Busy, 110_000).dot(), "ready");
    }

    /// A background agent asks at 90, and the main agent goes on. Each of its hooks is later
    /// than the last read of the status file, and the row must not change with them.
    #[test]
    fn a_prompt_of_a_background_agent_shows_while_the_main_agent_works() {
        let row = |asked: Option<i64>| {
            let mut e = events::Events::default();
            let mut put = |ts: i64, event: &str| {
                let line =
                    format!(r#"{{"event":"{event}","ts":{ts},"agent":"claude","session":"s"}}"#);
                e.ingest_at(line.as_bytes(), "day", ts as u64);
            };
            put(80, "UserPromptSubmit");
            if let Some(ts) = asked {
                put(ts, "PermissionRequest");
            }
            put(100, "PostToolUse");
            let mut row = Session {
                runtime: "claude".into(),
                status: "needs_you".into(),
                needs_input: true,
                status_detail: "permission prompt".into(),
                status_official: true,
                official: Some(rc_troll_session::Official::Waiting),
                status_updated_at: Some(90_400),
                status_read_at: Some(99_000),
                ..Default::default()
            };
            overlay(&mut row, &e.latest["s"], 101.);
            (row.dot().to_owned(), row.needs_input)
        };
        assert_eq!(row(None), ("attention".into(), true));
        assert_eq!(
            row(Some(90)),
            ("working".into(), false),
            "the person answered"
        );
    }

    /// The main agent has ended its turn, and one of its background agents asks. The prompt is
    /// a new question, also when the reply before it was read.
    #[test]
    fn a_prompt_shows_while_the_background_agent_still_counts_as_working() {
        let mut e = events::Events::default();
        for (line, offset) in [
            (
                r#"{"event":"UserPromptSubmit","ts":80,"agent":"claude","session":"s","turn":"t"}"#,
                20,
            ),
            (
                r#"{"event":"SubagentStart","ts":90,"agent":"claude","session":"s","agent_id":"w"}"#,
                50,
            ),
            (
                r#"{"event":"Stop","ts":100,"agent":"claude","session":"s","turn":"t","tasks":1}"#,
                100,
            ),
        ] {
            e.ingest_at(line.as_bytes(), "day", offset);
        }
        let row = |e: &events::Events, seen: &str| {
            let mut row = Session {
                runtime: "claude".into(),
                seen: seen.into(),
                ..Default::default()
            };
            overlay(&mut row, &e.latest["s"], 120.);
            (row.dot().to_owned(), row.needs_input)
        };
        assert_eq!(row(&e, "day:100"), ("working".into(), false));
        e.ingest_at(
            br#"{"event":"Notification","ts":110,"agent":"claude","session":"s","turn":"t","notification_type":"permission_prompt"}"#,
            "day",
            150,
        );
        assert_eq!(row(&e, "day:100"), ("attention".into(), true));
        assert_eq!(row(&e, "day:150"), ("ready".into(), true), "seen");
        // The same prompt reminds again, and that is no new question.
        e.ingest_at(
            br#"{"event":"Notification","ts":115,"agent":"claude","session":"s","turn":"t","notification_type":"permission_prompt"}"#,
            "day",
            200,
        );
        assert_eq!(row(&e, "day:150"), ("ready".into(), true));
    }

    /// A finished turn with a background shell. Claude Code changes its status when the shell
    /// ends, which is later than every hook event.
    #[test]
    fn a_shell_that_ends_changes_the_task_sign_and_not_the_unread_sign() {
        let mut e = events::Events::default();
        e.ingest_at(
            br#"{"event":"Stop","ts":100,"agent":"claude","session":"s","tasks":1}"#,
            "day",
            100,
        );
        let row = |official, status_updated_at, seen: &str| {
            let mut row = Session {
                runtime: "claude".into(),
                pane_id: "%7".into(),
                status: "idle".into(),
                status_official: true,
                official: Some(official),
                status_updated_at: Some(status_updated_at),
                seen: seen.into(),
                history: Some(e.latest["s"].session.clone()),
                ..Default::default()
            };
            overlay(&mut row, &e.latest["s"], 210.);
            row
        };
        use rc_troll_session::Official::{Idle, Shell};
        let running = row(Shell, 100_200, "");
        assert_eq!((running.dot(), running.tasks()), ("attention", 1));
        assert_eq!(running.unmarked(), None, "nobody cleared it");
        let ended = row(Idle, 160_000, "");
        assert_eq!((ended.dot(), ended.tasks()), ("attention", 0));
        assert!(ended.receipt().position.is_some());
        let read = row(Idle, 160_000, "day:100");
        assert_eq!((read.dot(), read.tasks()), ("ready", 0));
        assert_eq!(read.unmarked(), None, "tmux knows it");
    }

    /// The saved name decides which log is local, not the name that the network gives now.
    #[tokio::test]
    async fn a_restart_under_a_new_network_name_keeps_the_local_log() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let first = Discovery::open(config.clone(), true);
        let live = rc_troll_hooks::host::live().unwrap();
        assert_eq!(first.hostname(), live);
        let mut saved = fs::read_dir(root.path().join("host-names")).unwrap();
        let file = saved.next().unwrap().unwrap().path();
        assert!(saved.next().is_none());
        fs::write(file, "first-name\n").unwrap();
        let hosts = root.path().join("hosts");
        fs::create_dir_all(&hosts).unwrap();
        fs::write(
            hosts.join("first-name-2099-02-03.jsonl"),
            "{\"session\":\"kept\",\"agent\":\"claude\",\"ts\":10,\"event\":\"Stop\"}\n",
        )
        .unwrap();
        let second = Discovery::open(config, true);
        assert_eq!(second.hostname(), "first-name");
        let reader = &mut second.local.lock().await.reader;
        second
            .board
            .read(reader, root.path(), &second.hostname, "Local");
        assert!(reader.events.latest.contains_key("kept"));
    }

    #[tokio::test]
    async fn a_clear_marks_the_pane_once_for_each_reply() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let d = Discovery::open(config, true);
        let cleared = |offset| {
            let mut history = rc_troll_session::Session::default();
            history.state = rc_troll_session::State::Idle;
            history.ask_position = Some(rc_troll_session::Position {
                file: "day".into(),
                offset,
            });
            Session {
                host: "Local".into(),
                pane_id: "%7".into(),
                connection: "connected".into(),
                dot_state: "ready".into(),
                seen: "day:40".into(),
                history: Some(history),
                ..Default::default()
            }
        };
        let sent = || {
            let marked = d.marked.lock().unwrap();
            let key = ("Local".to_string(), "%7".to_string());
            marked.get(&key).map(|(ask, at)| (ask.offset, *at))
        };
        d.mark_panes(&[cleared(40)]);
        assert!(sent().is_none(), "the sidebar cleared it first");
        let mut unread = cleared(50);
        unread.dot_state = "attention".into();
        let mut offline = cleared(50);
        offline.connection = "offline".into();
        d.mark_panes(&[unread, offline]);
        assert!(sent().is_none());
        d.mark_panes(&[cleared(50)]);
        let first = sent().unwrap();
        assert_eq!(first.0, 50);
        d.mark_panes(&[cleared(50)]);
        assert_eq!(sent().unwrap(), first, "not again on each scan");
        d.mark_panes(&[cleared(60)]);
        assert_eq!(sent().unwrap().0, 60);
    }
}
