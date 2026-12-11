use crate::navigation::Target;
use agent_stat_session::{Position, receipt_covers};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "model_session.rs"]
mod session;
use session::{Event, Session, State};
#[path = "model_sources.rs"]
mod sources;
use sources::{Indexes, local_host, process_alive};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Red,
    Blue,
    Green,
    Orange,
    Purple,
    Secondary,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub groups: Vec<Group>,
    pub attention: usize,
    pub empty_hint: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub host: String,
    pub is_local: bool,
    pub connection: Option<String>,
    pub rows: Vec<Row>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub host: String,
    pub agent: String,
    pub folder: String,
    pub title: Option<String>,
    pub tab: Option<String>,
    pub detail: String,
    pub detail_primary: bool,
    pub age: String,
    pub accent: Accent,
    pub working: bool,
    pub target: Target,
    timestamp: i64,
    position: Option<Position>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Memory {
    dismissed: HashMap<String, i64>,
    acknowledged: HashMap<String, i64>,
    dismissed_positions: HashMap<String, Position>,
    acknowledged_positions: HashMap<String, Position>,
}
impl Memory {
    fn covered(&self, key: &str, s: &Session, dismiss: bool) -> bool {
        let (timestamps, positions) = if dismiss {
            (&self.dismissed, &self.dismissed_positions)
        } else {
            (&self.acknowledged, &self.acknowledged_positions)
        };
        receipt_covers(
            timestamps.get(key).copied(),
            positions.get(key),
            s.asked,
            s.ask_position.as_ref().map(Position::parts),
        )
    }
    fn mark(&mut self, key: &str, time: i64, pos: Option<&Position>, dismiss: bool) {
        let (times, positions) = if dismiss {
            (&mut self.dismissed, &mut self.dismissed_positions)
        } else {
            (&mut self.acknowledged, &mut self.acknowledged_positions)
        };
        let timestamp = times.entry(key.into()).or_default();
        *timestamp = (*timestamp).max(time);
        if let Some(p) = pos
            && positions.get(key).is_none_or(|old| old < p)
        {
            positions.insert(key.into(), p.clone());
        }
    }
    fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
}

pub struct Model {
    home: PathBuf,
    pub(super) events: PathBuf,
    pub(super) local: String,
    pub(super) routes: crate::Routes,
    pub(super) live_connections: BTreeMap<String, String>,
    memory_path: PathBuf,
    memory: Memory,
    base_path: PathBuf,
    base: Memory,
    base_stamp: Option<(u64, u64, i64, i64)>,
    sessions: HashMap<(String, String), Session>,
    files: HashMap<PathBuf, Cursor>,
    indexes: Indexes,
}
#[derive(Default)]
struct Cursor {
    inode: u64,
    size: u64,
    offset: u64,
    mtime: (i64, i64),
}
impl Model {
    pub fn new() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let events = events_directory(&home);
        let routes = crate::settings()
            .map(|settings| settings.peers.routes(None))
            .unwrap_or_default();
        let memory_path =
            path_from_env("AGENT_STAT_MEMORY", &home, ".config/agent-stat/memory.json");
        let base_path = path_from_env(
            "AGENT_STAT_BASE_MEMORY",
            &home,
            ".config/agent-stat/memory.json",
        );
        let memory = Memory::load(&memory_path).unwrap_or_else(|e| {
            eprintln!("Cannot read panel memory: {e}");
            Memory::default()
        });
        Self {
            home,
            events,
            local: local_host(),
            routes,
            live_connections: BTreeMap::new(),
            memory_path,
            memory,
            base_path,
            base: Memory::default(),
            base_stamp: None,
            sessions: HashMap::new(),
            files: HashMap::new(),
            indexes: Indexes::default(),
        }
    }
    pub fn replace_routes(&mut self, new: crate::Routes) {
        for name in self.routes.keys().filter(|name| !new.contains_key(*name)) {
            let directory = self.events.join("remote").join(name);
            self.files.retain(|path, _| !path.starts_with(&directory));
            self.sessions.retain(|(host, _), _| host != name);
        }
        self.routes = new;
    }
    pub fn use_observer_memory(&mut self) {
        self.memory_path = path_from_env(
            "AGENT_STAT_MEMORY",
            &self.home,
            ".config/remote-come-troll/menu-observer-memory.json",
        );
        self.memory = Memory::load(&self.memory_path).unwrap_or_else(|e| {
            eprintln!("Cannot read observer memory: {e}");
            Memory::default()
        });
    }
    pub fn acknowledge(&mut self, row: &Row) -> io::Result<()> {
        self.mark(row, false)
    }
    pub fn dismiss(&mut self, row: &Row) -> io::Result<()> {
        self.mark(row, true)
    }
    fn mark(&mut self, row: &Row, dismiss: bool) -> io::Result<()> {
        self.memory.mark(
            &format!("{}/{}", row.host, row.id),
            row.timestamp.max(now()),
            row.position.as_ref(),
            dismiss,
        );
        if let Some(parent) = self.memory_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self
            .memory_path
            .with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec(&self.memory)?)?;
        fs::rename(tmp, &self.memory_path)
    }
    pub fn refresh(&mut self) -> io::Result<Snapshot> {
        let now = now();
        self.read_base_memory()?;
        self.read_events(&self.events.join("hosts"), None)?;
        let (connections, remote_titles) = self.read_remotes(now)?;
        let local_titles = self.indexes.read(&self.home)?;
        let mut processes = HashMap::new();
        let mut visible = Vec::new();
        for ((host, id), s) in &mut self.sessions {
            let local = host == &self.local;
            if local
                && now - s.last <= 86400
                && let Some(pid) = s.pid
            {
                let identity = (pid, s.started.clone());
                s.reap(
                    *processes
                        .entry(identity)
                        .or_insert_with(|| process_alive(pid, &s.started)),
                    now,
                );
            }
            s.expire(now);
            let key = format!("{host}/{id}");
            if !s.visible(now)
                || self.memory.covered(&key, s, true)
                || self.base.covered(&key, s, true)
            {
                continue;
            }
            let ack = self.memory.covered(&key, s, false) || self.base.covered(&key, s, false);
            let needs = s.needs_attention(ack);
            let rank = if needs {
                0
            } else if s.busy() && s.accent(ack) != Accent::Secondary {
                1
            } else {
                2
            };
            let source_title = if local {
                local_titles.get(id).map(String::as_str)
            } else {
                remote_titles.get(host).and_then(|t| t[id].as_str())
            };
            let row = make_row(
                (host, id),
                s,
                local,
                ack,
                now,
                source_title,
                connections.get(host),
            );
            visible.push((rank, s.state, row));
        }
        Ok(group_rows(visible, connections, self.events.exists()))
    }
    fn read_base_memory(&mut self) -> io::Result<()> {
        if self.base_path == self.memory_path {
            return Ok(());
        }
        let stamp = match fs::metadata(&self.base_path) {
            Ok(m) => Some((m.ino(), m.len(), m.mtime(), m.mtime_nsec())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if self.base_stamp != stamp {
            match Memory::load(&self.base_path) {
                Ok(base) => self.base = base,
                Err(e) => eprintln!("Cannot read Swift panel memory: {e}"),
            }
            self.base_stamp = stamp;
        }
        Ok(())
    }
    fn read_remotes(
        &mut self,
        now: i64,
    ) -> io::Result<(BTreeMap<String, String>, HashMap<String, Value>)> {
        let mut connections = BTreeMap::new();
        let mut remote_titles = HashMap::new();
        let streams: Vec<_> = self
            .routes
            .iter()
            .filter(|(host, route)| host.as_str() != self.local && !route.events.is_empty())
            .map(|(host, _)| host.clone())
            .collect();
        for host in streams {
            let dir = self.events.join("remote").join(&host).join("hosts");
            self.read_events(&dir, Some(&host))?;
            let status = read_json(&dir.join("alive.json"))?;
            let time = status["time"].as_i64().unwrap_or(0);
            if let Some(alive) = status["alive"].as_object() {
                for (id, running) in alive {
                    if let (Some(s), Some(running)) = (
                        self.sessions.get_mut(&(host.clone(), id.clone())),
                        running.as_bool(),
                    ) {
                        s.reap(running, time);
                    }
                }
            }
            let state = self
                .live_connections
                .get(&host)
                .map(String::as_str)
                .unwrap_or(if now - time <= 20 {
                    "connected"
                } else {
                    "offline"
                });
            let label = if state != "offline" {
                state.to_owned()
            } else if time > 0 {
                format!("offline, updated {} ago", duration(now - time))
            } else {
                "offline".into()
            };
            connections.insert(host.clone(), label);
            remote_titles.insert(host, read_json(&dir.join("titles.json"))?);
        }
        Ok((connections, remote_titles))
    }
    fn read_events(&mut self, dir: &Path, host_override: Option<&str>) -> io::Result<()> {
        let mut paths = directory(dir)?
            .into_iter()
            .filter(|p| {
                p.extension().is_some_and(|e| e == "jsonl")
                    && !p.to_string_lossy().contains(".sync-conflict")
            })
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap().to_string_lossy();
            let stem = name.trim_end_matches(".jsonl");
            let host = host_override.unwrap_or_else(|| stem.rsplitn(4, '-').nth(3).unwrap_or(stem));
            let meta = match fs::metadata(&path) {
                Ok(m) if m.is_file() => m,
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let cursor = self.files.entry(path.clone()).or_default();
            if !cursor.changed(&meta) {
                continue;
            }
            let mut reader = BufReader::new(File::open(&path)?);
            reader.seek(SeekFrom::Start(cursor.offset))?;
            let mut line = Vec::new();
            loop {
                line.clear();
                let n = reader.read_until(b'\n', &mut line)?;
                if n == 0 || line.last() != Some(&b'\n') {
                    break;
                }
                cursor.offset += n as u64;
                let Ok(mut event) = serde_json::from_slice::<Event>(&line) else {
                    continue;
                };
                let Some(id) = event.session.take().filter(|id| !id.is_empty()) else {
                    continue;
                };
                let key = (host.to_owned(), id);
                if event.event == "Acknowledged" {
                    if self.sessions.contains_key(&key)
                        && let (Some(file), Some(offset)) = (event.file, event.offset)
                    {
                        self.memory.mark(
                            &format!("{}/{}", key.0, key.1),
                            event.ts,
                            Some(&Position { file, offset }),
                            false,
                        );
                    }
                    continue;
                }
                let missing_parent = event.agent_id.as_ref().is_some_and(|id| !id.is_empty())
                    || event.event == "RunEnd";
                if missing_parent && !self.sessions.contains_key(&key) {
                    continue;
                }
                self.sessions.entry(key).or_default().apply(
                    event,
                    Position {
                        file: name.to_string(),
                        offset: cursor.offset,
                    },
                );
            }
            cursor.size = meta.len();
            cursor.inode = meta.ino();
            cursor.mtime = (meta.mtime(), meta.mtime_nsec());
        }
        Ok(())
    }
}
impl Cursor {
    fn changed(&mut self, meta: &Metadata) -> bool {
        let changed_time = self.mtime != (meta.mtime(), meta.mtime_nsec());
        if self.inode != meta.ino()
            || meta.len() < self.size
            || (self.size == meta.len() && changed_time)
        {
            self.offset = 0;
        }
        self.inode != meta.ino() || meta.len() != self.size || changed_time
    }
}
// The renderer receives presentation fields and a captured navigation target for the same event.
fn make_row(
    (host, id): (&str, &str),
    s: &Session,
    local: bool,
    ack: bool,
    now: i64,
    source_title: Option<&str>,
    connection: Option<&String>,
) -> Row {
    let title = if s.agent == "codex" {
        source_title.filter(|s| !s.is_empty()).unwrap_or(&s.title)
    } else {
        &s.title
    };
    let title = (!title.is_empty()).then(|| title.chars().take(200).collect::<String>());
    let target = Target {
        host: host.to_owned(),
        local,
        folder: if s.launch.is_empty() {
            s.cwd.clone()
        } else {
            s.launch.clone()
        },
        title: title.clone().unwrap_or_default(),
        tty: s.tty.clone(),
        pid: s.pid,
        started: s.started.clone(),
        term: s.term.clone(),
        pane: s.pane.clone(),
        socket: s.socket.clone(),
        alive: s.alive,
        refusal: connection
            .as_ref()
            .filter(|s| s.as_str() != "connected")
            .map(|_| format!("no live status from {host}, so its pane may hold another run")),
    };
    Row {
        id: id.to_owned(),
        host: host.to_owned(),
        agent: if s.agent.is_empty() {
            "unknown".into()
        } else {
            s.agent.clone()
        },
        folder: Path::new(&s.cwd)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&s.cwd)
            .into(),
        title: title.clone(),
        tab: title,
        detail: s.detail(now),
        detail_primary: matches!(s.state, State::Idle | State::Waiting),
        age: duration(now - s.last),
        accent: s.accent(ack),
        working: s.busy(),
        target,
        timestamp: s.last,
        position: s.position.clone(),
    }
}
fn group_rows(
    mut visible: Vec<(u8, State, Row)>,
    mut connections: BTreeMap<String, String>,
    installed: bool,
) -> Snapshot {
    visible.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.2.timestamp.cmp(&a.2.timestamp))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    let mut groups: Vec<Group> = Vec::new();
    let attention = visible.iter().filter(|r| r.0 == 0).count();
    let refusals = visible
        .iter()
        .map(|(_, _, row)| shared_refusal(row, &visible))
        .collect::<Vec<_>>();
    for ((_, _, mut row), refusal) in visible.into_iter().zip(refusals) {
        if refusal.is_some() {
            row.target.refusal = refusal;
        }
        if let Some(group) = groups.iter_mut().find(|g| g.host == row.host) {
            group.rows.push(row);
            continue;
        }
        groups.push(Group {
            connection: connections.remove(&row.host),
            host: row.host.clone(),
            is_local: row.target.local,
            rows: vec![row],
        });
    }
    groups.sort_by_key(|g| !g.is_local);
    groups.extend(connections.into_iter().map(|(host, state)| Group {
        host,
        is_local: false,
        connection: Some(state),
        rows: vec![],
    }));
    let empty_hint = groups.is_empty().then(|| {
        if installed {
            "No sessions to show."
        } else {
            "No events directory yet.\nRun install.py --apply from the agent-stat repo."
        }
        .into()
    });
    Snapshot {
        groups,
        attention,
        empty_hint,
    }
}
fn shared_refusal(row: &Row, rows: &[(u8, State, Row)]) -> Option<String> {
    let t = &row.target;
    if t.pane.is_empty() || t.folder.is_empty() {
        return None;
    }
    let count = rows
        .iter()
        .filter(|(_, state, r)| {
            let o = &r.target;
            o.host == t.host
                && o.pane == t.pane
                && o.alive != Some(false)
                && *state != State::Ended
                && (o.socket == t.socket || o.socket.is_empty() || t.socket.is_empty())
                && (o.folder == t.folder
                    || fs::canonicalize(&o.folder)
                        .ok()
                        .is_some_and(|p| Some(p) == fs::canonicalize(&t.folder).ok()))
        })
        .count();
    (count > 1).then(|| {
        format!(
            "pane {} is shared by {count} sessions on {}",
            t.pane, t.host
        )
    })
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3570 {
        return format!("{}m", (seconds + 30) / 60);
    }
    if seconds < 84600 {
        return format!("{}h", (seconds + 1800) / 3600);
    }
    format!("{}d", (seconds + 43200) / 86400)
}
pub(super) fn events_directory(home: &Path) -> PathBuf {
    crate::settings()
        .map(|settings| settings.events.clone())
        .unwrap_or_else(|| path_from_env("AGENT_STAT_DIR", home, ".local/state/agent-stat"))
}
fn path_from_env(var: &str, home: &Path, default: &str) -> PathBuf {
    match std::env::var(var).ok().filter(|s| !s.is_empty()) {
        Some(s) => s
            .strip_prefix("~/")
            .map(|tail| home.join(tail))
            .unwrap_or_else(|| s.into()),
        None => home.join(default),
    }
}
fn directory(path: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(path) {
        Ok(dir) => dir.map(|e| e.map(|e| e.path())).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}
fn read_json(path: &Path) -> io::Result<Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn replay_and_actions_keep_machine_order_and_same_second_receipts() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "agent-stat-rust-model-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let local = root.join("hosts");
        let remote = root.join("remote/office/hosts");
        fs::create_dir_all(&local)?;
        fs::create_dir_all(&remote)?;
        let file = local.join("test-host-2026-12-10.jsonl");
        let mut log = File::create(&file)?;
        let ts = now();
        let record = |id: &str, event: &str| json!({"ts":ts,"event":event,"agent":"codex","session":id,"cwd":"/some/folder"});
        writeln!(log, "{}", record("work", "UserPromptSubmit"))?;
        writeln!(log, "{}", record("ask", "PermissionRequest"))?;
        fs::write(
            remote.join("office-2026-12-10.jsonl"),
            format!("{}\n", record("remote", "Stop")),
        )?;
        fs::write(
            remote.join("alive.json"),
            json!({"time":ts,"alive":{"remote":true}}).to_string(),
        )?;
        fs::write(
            remote.join("titles.json"),
            json!({"remote":"Remote session"}).to_string(),
        )?;
        let mut model = Model::new();
        model.home = root.clone();
        model.events = root.clone();
        model.local = "test-host".into();
        model.memory = Memory::default();
        model.memory_path = root.join("preview.json");
        model.base_path = root.join("base.json");
        model.routes.insert(
            "office".into(),
            rc_troll_config::Route {
                events: vec!["unused".into()],
                ..Default::default()
            },
        );
        let snapshot = model.refresh()?;
        assert_eq!(snapshot.attention, 2);
        assert_eq!(
            snapshot
                .groups
                .iter()
                .map(|g| g.host.as_str())
                .collect::<Vec<_>>(),
            ["test-host", "office"]
        );
        assert_eq!(
            snapshot.groups[1].rows[0].title.as_deref(),
            Some("Remote session")
        );
        let row = &snapshot.groups[0].rows[0];
        assert_eq!(row.id, "ask");
        assert_eq!(row.accent, Accent::Red);
        model.acknowledge(row)?;
        assert_eq!(model.refresh()?.attention, 1);
        model.dismiss(row)?;
        writeln!(log, "{}", record("ask", "PostToolUse"))?;
        assert_eq!(model.refresh()?.groups[0].rows.len(), 1);
        let ask = record("ask", "Stop").to_string();
        write!(log, "{ask}")?;
        assert_eq!(model.refresh()?.groups[0].rows.len(), 1);
        writeln!(log)?;
        model.acknowledge(row)?; // The click covered the old permission request.
        let fresh = model.refresh()?;
        assert_eq!(fresh.attention, 2);
        assert_eq!(fresh.groups[0].rows[0].id, "ask");
        assert!(!model.base_path.exists());
        fs::write(
            &model.base_path,
            json!({"dismissed":{"test-host/ask":ts}}).to_string(),
        )?;
        assert_eq!(model.refresh()?.groups[0].rows.len(), 1);
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
