//! One event store shared by discovery, the HTTP handler and the menu worker.
use super::{
    Scope, Session,
    events::{Event, Events, Reader},
    scan::Processes,
};
use rc_troll_session::{Action, LiveRow, Memory, State, Store};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct Board(Arc<Mutex<Journal>>);
struct Journal {
    store: Store,
    path: PathBuf,
    legacy: Vec<Memory>,
    roots: BTreeMap<String, (PathBuf, String)>,
    dirty: bool,
    saved: Option<Instant>,
    writer: Option<fs::File>,
}

pub(super) fn legacy_memory() -> Vec<Memory> {
    let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
    let mut paths = vec![
        env::var_os("RC_TROLL_MEMORY")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/rc-troll/memory.json")),
        env::var_os("RC_TROLL_BASE_MEMORY")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/remote-come-troll/menu-observer-memory.json")),
    ];
    paths.dedup();
    paths
        .into_iter()
        .filter_map(|path| match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(memory) => Some(memory),
                Err(e) => {
                    tracing::warn!(%e,"cannot read legacy receipts");
                    None
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!(%e,"cannot open legacy receipts");
                None
            }
        })
        .collect()
}

impl Journal {
    fn flush(&mut self, force: bool) -> io::Result<()> {
        if !self.dirty
            || self.writer.is_none()
            || (!force
                && self
                    .saved
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(15)))
        {
            return Ok(());
        }
        self.store.save(&self.path)?;
        self.dirty = false;
        for (label, (dir, hostname)) in &self.roots {
            super::retention::prune(&self.store, dir, hostname, label)?;
        }
        self.saved = Some(Instant::now());
        Ok(())
    }
}
impl Drop for Journal {
    fn drop(&mut self) {
        if let Err(e) = self.flush(true) {
            tracing::error!(%e, "checkpoint failed on shutdown");
        }
    }
}

impl Board {
    pub fn new(root: &Path, writable: bool) -> Self {
        let path = root.join("state.json");
        let mut writer = writable
            .then(|| {
                // A restart can overlap the previous instance's shutdown. Retry
                // briefly before leaving the checkpoint read-only.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
                loop {
                    match super::retention::lock(root) {
                        Ok(file) => return Some(file),
                        Err(_) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        Err(e) => {
                            tracing::warn!(%e, "checkpoint writer unavailable");
                            return None;
                        }
                    }
                }
            })
            .flatten();
        let mut store = Store::load(&path).unwrap_or_else(|e| {
            tracing::error!(%e,"checkpoint unreadable, leaving it intact");
            writer = None;
            Store::default()
        });
        store.local = "Local".into();
        store.sessions.retain(|_, s| {
            s.alive = None;
            s.position.is_some()
        });
        Self(Arc::new(Mutex::new(Journal {
            store,
            path,
            legacy: legacy_memory(),
            roots: Default::default(),
            dirty: false,
            saved: None,
            writer,
        })))
    }
    pub fn read(&self, reader: &mut Reader, root: &Path, hostname: &str, host: &str) {
        let mut journal = self.0.lock().unwrap();
        journal
            .roots
            .insert(host.into(), (root.join("hosts"), hostname.into()));
        let Journal {
            store,
            legacy,
            dirty,
            ..
        } = &mut *journal;
        if !reader.loaded {
            for old in legacy.iter() {
                store.memory.import(old, hostname, host);
                store.memory.import(old, host, host);
            }
        }
        match reader.read(store, root, hostname, host) {
            Ok(changed) => *dirty |= changed,
            Err(e) => tracing::error!(%e, %host,"event replay failed"),
        }
    }
    pub fn tail(&self, host: &str, events: &Events) {
        let mut journal = self.0.lock().unwrap();
        let Journal { store, dirty, .. } = &mut *journal;
        for (id, event) in &events.latest {
            let key = format!("{host}/{id}");
            let saved = store.sessions.entry(key.clone()).or_default();
            if saved.position < event.position {
                *saved = event.session.clone();
                *dirty = true;
            }
            if let Some(p) = &event.session.acknowledged
                && store
                    .memory
                    .acknowledged_positions
                    .get(&key)
                    .is_none_or(|old| old < p)
            {
                store.memory.mark(&key, event.last, Some(p), false);
                *dirty = true;
            }
        }
    }
    /// Overlay the latest complete events on copies of the last verified targets.
    /// A log record alone cannot create a target or supply its pane or PID.
    pub fn apply_events(&self, rows: &mut Vec<Session>) {
        let journal = self.0.lock().unwrap();
        let now = super::now_secs();
        rows.retain_mut(|row| {
            let key = format!("{}/{}", row.host, row.session_id);
            if let Some(session) = journal.store.sessions.get(&key)
                && session.position.is_some()
                && row.matches_event(session)
            {
                if session.terminated {
                    return false;
                }
                let event = Event::from_session(&row.session_id, session.clone());
                super::overlay(row, &event, now);
            }
            true
        });
    }
    pub fn processes(&self, host: &str, procs: &Processes) {
        let mut journal = self.0.lock().unwrap();
        let prefix = format!("{host}/");
        let now = super::now_secs() as i64;
        journal.store.sessions.retain(|key, s| {
            if !key.starts_with(&prefix) {
                return true;
            }
            if s.terminated {
                s.reap(false, now);
            } else if let Some(pid) = s.pid {
                let running = procs.get(&pid).is_some_and(|p| {
                    !p.stat.contains('Z')
                        && (if s.started.is_empty() {
                            now - s.last <= 86400
                        } else {
                            p.started
                                .split_whitespace()
                                .eq(s.started.split_whitespace())
                        })
                });
                s.reap(running, now);
            }
            s.alive == Some(true) || now - s.last <= 86400
        });
    }
    pub fn mark(&self, action: Action) -> io::Result<()> {
        let mut journal = self.0.lock().unwrap();
        if journal.writer.is_none() {
            return Err(io::Error::other(
                "Another instance owns the session checkpoint",
            ));
        }
        journal.store.reduce(action);
        journal.dirty = true;
        journal.flush(true)
    }

    pub fn select(
        &self,
        sessions: Vec<Session>,
        hosts: BTreeMap<String, String>,
        scope: Scope,
    ) -> Vec<Session> {
        let mut journal = self.0.lock().unwrap();
        let store = &mut journal.store;
        let now = super::now_secs() as i64;
        let mut batches: BTreeMap<String, Vec<LiveRow>> = BTreeMap::new();
        for s in sessions {
            batches.entry(s.host.clone()).or_default().push(s);
        }
        store.live.clear();
        store.connections.clear();
        for (host, status) in &hosts {
            store.reduce(Action::Connection(host.clone(), status.clone()));
            store.reduce(Action::Live(
                host.clone(),
                batches.remove(host).unwrap_or_default(),
            ));
        }
        let known = match scope {
            Scope::Agents => store.known(now),
            Scope::All | Scope::Tmux => store.visible(now),
        };
        let mut rows = Vec::new();
        for row in known {
            // Only the process scan establishes tmux ownership. An old hook may
            // still name a pane. Offline hosts retain their last verified scan.
            if scope != Scope::All
                && row
                    .live
                    .is_none_or(|s| s.pane_id.is_empty() || s.agent_pid <= 0)
            {
                continue;
            }
            let Some(connection) = row.connection else {
                continue;
            };
            let event = row.session;
            let mut s = if let Some(s) = row.live {
                s.clone()
            } else {
                // Log-only rows may be displayed, but never become terminal targets.
                if connection != "connected" || event.terminated {
                    continue;
                }
                let dot = if event.busy_at(now) {
                    "working"
                } else if event.state == State::Failed {
                    "failed"
                } else if event.needs_attention(row.ack) {
                    "attention"
                } else {
                    "ready"
                };
                Session {
                    session_id: row.id.into(),
                    host: row.host.into(),
                    runtime: event.agent.clone(),
                    title: event.title.clone(),
                    cwd: event.cwd.clone(),
                    pane_id: event.pane.clone(),
                    agent_pid: event.pid.unwrap_or_default(),
                    updated_at: Some(event.last * 1000),
                    status: match dot {
                        "working" => "busy",
                        "attention" | "failed" => "needs_you",
                        _ => "idle",
                    }
                    .into(),
                    status_detail: event.detail(now),
                    dot_state: dot.into(),
                    needs_input: !event.blocking.is_empty(),
                    ..Default::default()
                }
            };
            if s.matches_event(event) {
                if !event.title.is_empty() && !s.named {
                    s.title.clone_from(&event.title)
                }
                s.history = Some(event.clone());
            }
            if row.ack && s.status == "needs_you" {
                s.status = "idle".into();
                if s.dot_state != "failed" {
                    s.dot_state = "ready".into()
                }
            }
            s.connection = connection.clone();
            rows.push(s);
        }
        if let Err(e) = journal.flush(false) {
            tracing::error!(%e,"checkpoint failed");
        }
        super::merge(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn menu_actions_cover_only_the_displayed_ask_across_restart() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("hosts"))?;
        let day = temp.path().join("hosts/desk-2099-05-06.jsonl");
        let mut log = fs::File::create(&day)?;
        let ask = r#"{"session":"test","agent":"claude","ts":100,"title":"Recorded","event":"PermissionRequest"}"#;
        writeln!(log, "{ask}")?;
        let rows = |board: &Board| {
            board.select(
                vec![Session {
                    session_id: "test".into(),
                    host: "office".into(),
                    title: "Fallback".into(),
                    pane_id: "%8".into(),
                    status: "needs_you".into(),
                    needs_input: true,
                    ..Default::default()
                }],
                BTreeMap::from([("office".into(), "connected".into())]),
                Scope::All,
            )
        };
        let board = Board::new(temp.path(), true);
        board.read(&mut Reader::default(), temp.path(), "desk", "office");
        let first = rows(&board);
        assert_eq!(first[0].public()["title"], "Recorded");
        assert_eq!(first[0].public()["paneId"], "%8");
        assert_eq!(first[0].dot(), "attention");
        let pos = first[0].history.as_ref().unwrap().position.clone();
        board.mark(Action::Ack("office/test".into(), 100, pos.clone()))?;
        assert_eq!(rows(&board)[0].dot(), "ready");
        assert!(rows(&board)[0].needs_input);
        board.mark(Action::Dismiss("office/test".into(), 100, pos.clone()))?;
        assert!(rows(&board).is_empty());
        drop(board);
        let board = Board::new(temp.path(), true);
        let mut reader = Reader::default();
        board.read(&mut reader, temp.path(), "desk", "office");
        assert!(rows(&board).is_empty());
        writeln!(log, "{ask}")?;
        board.read(&mut reader, temp.path(), "desk", "office");
        board.mark(Action::Ack("office/test".into(), 100, pos))?;
        assert_eq!(rows(&board)[0].dot(), "attention");
        Ok(())
    }

    #[test]
    fn a_saved_name_wins_over_the_name_from_an_older_event() {
        let temp = tempfile::tempdir().unwrap();
        let board = Board::new(temp.path(), false);
        let event = serde_json::from_str(
            r#"{"ts":1000,"event":"Stop","session":"run","title":"Before","agent_pid":123}"#,
        )
        .unwrap();
        board.0.lock().unwrap().store.reduce(Action::Event(
            "office".into(),
            Box::new(event),
            rc_troll_session::Position {
                file: "x".into(),
                offset: 1,
            },
        ));
        for (named, title) in [(false, "Before"), (true, "After")] {
            let row = Session {
                host: "office".into(),
                session_id: "run".into(),
                title: "After".into(),
                named,
                agent_pid: 123,
                ..Default::default()
            };
            let hosts = BTreeMap::from([("office".into(), "connected".into())]);
            assert_eq!(board.select(vec![row], hosts, Scope::All)[0].title, title);
        }
    }

    #[test]
    fn a_new_scan_drops_unconfirmed_rows_and_removed_hosts() {
        let temp = tempfile::tempdir().unwrap();
        let board = Board::new(temp.path(), false);
        let hosts = BTreeMap::from([("office".into(), "connected".into())]);
        let rows = vec![Session {
            host: "office".into(),
            session_id: "run".into(),
            status: "busy".into(),
            agent_pid: 123,
            ..Default::default()
        }];
        assert_eq!(
            board.select(rows.clone(), hosts.clone(), Scope::All).len(),
            1
        );
        assert!(board.select(vec![], hosts, Scope::All).is_empty());
        assert!(board.select(rows, BTreeMap::new(), Scope::All).is_empty());
    }
}
