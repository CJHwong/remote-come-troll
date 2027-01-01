use crate::{Event, Position, Session, State, receipt_covers};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// One live row from the discovery. The store merges it with the event session.
#[derive(Clone, Default, Debug)]
pub struct LiveRow {
    pub history: Option<Session>,
    pub connection: String,
    pub session_id: String,
    pub runtime: String,
    pub profile: String,
    pub title: String,
    /// The title is the name that the agent has saved now. A hook event only carries the
    /// name from its own time, so it must not replace this one.
    pub named: bool,
    pub status: String,
    pub status_detail: String,
    pub dot_state: String,
    pub needs_input: bool,
    pub status_official: bool,
    /// What Claude Code itself says. `status` has no word for an idle agent with a running shell.
    pub official: Option<crate::Official>,
    pub status_updated_at: Option<i64>,
    /// When the scan read the published status.
    pub status_read_at: Option<i64>,
    pub seen: String,
    pub cwd: String,
    pub pane_id: String,
    pub tmux_target: String,
    pub agent_pid: i32,
    pub transcript_path: String,
    pub started_at: Option<i64>,
    /// The agent's process start time as `ps -o lstart` printed it during the scan.
    /// Discovery and the terminal check read the same table on the same host, so
    /// an exact match ties a target to the process discovery saw.
    pub process_started: String,
    pub updated_at: Option<i64>,
    pub config_dir: String,
    pub host: String,
    pub ssh: String,
    /// The agent's own hook ties this pane to exactly this session.
    pub thread_verified: bool,
}
/// What a row showed when a person cleared it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Receipt {
    pub at: i64,
    pub position: Option<Position>,
}
impl Receipt {
    /// Never cover more than `current`. A receipt from a browser must not hide a later ask.
    pub fn limited_to(self, current: &Self) -> Self {
        Self {
            at: self.at.min(current.at),
            position: self
                .position
                .zip(current.position.clone())
                .map(|(shown, latest)| shown.min(latest)),
        }
    }
}

impl LiveRow {
    /// The event position is left out when the process reported a newer status than the log.
    pub fn receipt(&self) -> Receipt {
        Receipt {
            at: self.activity_ms().unwrap_or_default() / 1000,
            position: self
                .history
                .as_ref()
                .filter(|event| !self.superseded(event))
                .and_then(|event| event.position.clone()),
        }
    }
    pub fn matches_event(&self, session: &Session) -> bool {
        (self.runtime.is_empty() || session.agent.is_empty() || session.agent == self.runtime)
            && session
                .pid
                .is_none_or(|pid| self.agent_pid <= 0 || pid == self.agent_pid)
    }
    pub fn activity_ms(&self) -> Option<i64> {
        self.updated_at.max(self.status_updated_at)
    }
    pub fn newer_status_than(&self, hook_seconds: i64) -> bool {
        self.status_official
            && self
                .status_updated_at
                .is_some_and(|ts| crate::supersedes(ts, hook_seconds))
    }
    fn prompt_outlives(&self, session: &Session) -> bool {
        self.official
            .zip(self.status_updated_at)
            .zip(self.status_read_at)
            .is_some_and(|((official, since), read)| official.outlives(since, read, session))
    }
    /// Whether the published status replaces the state in the log. A finished turn keeps its
    /// own state when the agent only stays idle, also after a background task ends.
    pub fn superseded(&self, session: &Session) -> bool {
        if self.prompt_outlives(session) {
            return true;
        }
        let rests = self.official.is_some_and(crate::Official::rests);
        self.newer_status_than(session.phase_time()) && !(rests && session.state == State::Idle)
    }
    /// The ask that a person cleared here, if the tmux marker of the pane does not cover it.
    pub fn unmarked(&self) -> Option<&Position> {
        let session = self.history.as_ref()?;
        let ask = session.ask_position.as_ref()?;
        let cleared = matches!(session.state, State::Idle | State::Waiting)
            && self.dot() == "ready"
            && !self.pane_id.is_empty();
        let marked = crate::marker_parts(&self.seen).is_some_and(|end| end >= ask.parts());
        (cleared && !marked).then_some(ask)
    }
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
    /// Background tasks that run while the agent does not.
    pub fn tasks(&self) -> u32 {
        let nothing = Session::default();
        let session = self.history.as_ref().unwrap_or(&nothing);
        match self.official {
            Some(official) => official.tasks(session, self.status_updated_at.unwrap_or_default()),
            None => session.tasks,
        }
    }
    pub fn public(&self) -> Value {
        json!({"id":self.session_id,"runtime":self.runtime,"profile":self.profile,"title":self.title,
            "status":self.status,"statusDetail":self.status_detail,"dotState":self.dot(),"needsInput":self.needs_input,"cwd":self.cwd,"paneId":self.pane_id,
            "tmuxTarget":self.tmux_target,"startedAt":self.started_at,"updatedAt":self.updated_at,
            "hasTranscript":!self.transcript_path.is_empty(),"host":self.host,
            "tasks":self.tasks(),"receipt":self.receipt()})
    }
}
/// The one acknowledgement and dismissal record, keyed by "host/id".
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Memory {
    pub dismissed: BTreeMap<String, i64>,
    pub acknowledged: BTreeMap<String, i64>,
    pub dismissed_positions: BTreeMap<String, Position>,
    pub acknowledged_positions: BTreeMap<String, Position>,
}

impl Memory {
    fn parts(&self, dismiss: bool) -> (&BTreeMap<String, i64>, &BTreeMap<String, Position>) {
        if dismiss {
            (&self.dismissed, &self.dismissed_positions)
        } else {
            (&self.acknowledged, &self.acknowledged_positions)
        }
    }

    pub fn covered(&self, key: &str, session: &Session, dismiss: bool) -> bool {
        let (times, positions) = self.parts(dismiss);
        receipt_covers(
            times.get(key).copied(),
            positions.get(key),
            if session.ask_position.is_some() {
                session.asked
            } else {
                session.last
            },
            session.ask_position.as_ref().map(Position::parts),
        )
    }

    pub fn invalidate(&mut self, host: &str, file: &str) {
        let prefix = format!("{host}/");
        for (times, positions) in [
            (&mut self.dismissed, &mut self.dismissed_positions),
            (&mut self.acknowledged, &mut self.acknowledged_positions),
        ] {
            positions.retain(|key, pos| {
                if key.starts_with(&prefix) && pos.file == file {
                    times.remove(key);
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn import(&mut self, other: &Self, source: &str, host: &str) {
        for dismiss in [false, true] {
            let (times, positions) = other.parts(dismiss);
            for (key, time) in times {
                if let Some((name, id)) = key.split_once('/')
                    && name == source
                {
                    self.mark(&format!("{host}/{id}"), *time, positions.get(key), dismiss);
                }
            }
        }
    }

    pub fn covered_at(&self, key: &str, asked: i64, dismiss: bool) -> bool {
        let (times, positions) = self.parts(dismiss);
        receipt_covers(times.get(key).copied(), positions.get(key), asked, None)
    }

    pub fn mark(&mut self, key: &str, time: i64, pos: Option<&Position>, dismiss: bool) {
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

    pub fn show(&mut self, key: &str) {
        self.dismissed.remove(key);
        self.dismissed_positions.remove(key);
    }
}

pub enum Action {
    Event(String, Box<Event>, Position),
    Live(String, Vec<LiveRow>),
    Connection(String, String),
    Ack(String, i64, Option<Position>),
    Dismiss(String, i64, Option<Position>),
    /// Something waits for the user in this session, so its hidden row comes back.
    Show(String),
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Store {
    pub local: String,
    pub sessions: BTreeMap<String, Session>,
    #[serde(skip)]
    pub live: BTreeMap<String, LiveRow>,
    #[serde(skip)]
    pub connections: BTreeMap<String, String>,
    pub memory: Memory,
    pub cursors: BTreeMap<String, Position>,
    pub files: BTreeMap<String, FileCursor>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
pub struct FileCursor {
    pub inode: u64,
    pub size: u64,
    pub modified: (i64, i64),
    pub offset: u64,
    pub records: u64,
    pub clean: bool,
}

pub struct Visible<'a> {
    pub host: &'a str,
    pub id: &'a str,
    pub session: &'a Session,
    pub live: Option<&'a LiveRow>,
    pub connection: Option<&'a String>,
    pub ack: bool,
    /// The user does not want to see it now.
    pub hidden: bool,
}

impl Store {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let parent = path.parent().unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&serde_json::to_vec(self)?)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        fs::File::open(parent)?.sync_all()
    }

    pub fn reduce(&mut self, action: Action) {
        match action {
            Action::Event(host, event, position) => {
                let event = *event;
                let Some(id) = event.session.clone().filter(|id| !id.is_empty()) else {
                    return;
                };
                let key = format!("{host}/{id}");
                let cursor = self.cursors.entry(host).or_insert_with(|| position.clone());
                if *cursor < position {
                    *cursor = position.clone();
                }
                if event.event == "Acknowledged" {
                    if let (Some(file), Some(offset)) = (event.file, event.offset)
                        && !file.is_empty()
                        && !file.contains(['/', '\\'])
                        && offset > 0
                    {
                        self.memory
                            .mark(&key, event.ts, Some(&Position { file, offset }), false);
                    }
                    return;
                }
                if (event.event == "RunEnd"
                    || event.agent_id.as_deref().is_some_and(|s| !s.is_empty()))
                    && !self.sessions.contains_key(&key)
                {
                    return;
                }
                self.sessions.entry(key).or_default().apply(event, position);
            }
            Action::Live(host, rows) => {
                // A successful discovery is a replacement, including an empty result.
                self.live
                    .retain(|key, _| key.split_once('/').is_none_or(|(name, _)| name != host));
                // The checkpoint keys a session by host and id. Two runtimes that report one
                // id on one host would share that key, so neither becomes a live target.
                let mut runtimes: BTreeMap<&str, &str> = BTreeMap::new();
                let mut clashing = std::collections::BTreeSet::new();
                for row in &rows {
                    let seen = runtimes.entry(&row.session_id).or_insert(&row.runtime);
                    if *seen != row.runtime {
                        clashing.insert(row.session_id.clone());
                    }
                }
                for row in rows {
                    if clashing.contains(&row.session_id) {
                        continue;
                    }
                    let key = format!("{host}/{}", row.session_id);
                    let session = self.sessions.entry(key.clone()).or_default();
                    // The event phase is needed for the next event, even while the
                    // live process supplies a different presentation state.
                    if session.position.is_none() {
                        session.agent.clone_from(&row.runtime);
                        session.cwd.clone_from(&row.cwd);
                        session.launch.clone_from(&row.cwd);
                        session.title.clone_from(&row.title);
                        session.pane.clone_from(&row.pane_id);
                        session.pid = (row.agent_pid > 0).then_some(row.agent_pid);
                        session.last = row.updated_at.unwrap_or(0) / 1000;
                        session.state = live_state(&row);
                    }
                    self.live.insert(key, row);
                }
                self.sessions
                    .retain(|key, s| s.position.is_some() || self.live.contains_key(key));
            }
            Action::Connection(host, status) => {
                self.connections.insert(host, status);
            }
            Action::Ack(key, at, pos) => self.memory.mark(&key, at, pos.as_ref(), false),
            Action::Dismiss(key, at, pos) => self.memory.mark(&key, at, pos.as_ref(), true),
            Action::Show(key) => self.memory.show(&key),
        }
    }

    pub fn visible(&self, now: i64) -> Vec<Visible<'_>> {
        let mut rows = self.known(now);
        rows.retain(|row| !row.hidden);
        rows
    }

    /// The visible rows and the ones that the user hid.
    pub fn known(&self, now: i64) -> Vec<Visible<'_>> {
        let mut rows = Vec::new();
        for (key, session) in &self.sessions {
            let Some((host, id)) = key.split_once('/') else {
                continue;
            };
            let live = self.live.get(key);
            if session.terminated && live.is_none_or(|row| row.matches_event(session)) {
                continue;
            }
            if live.is_none()
                && (session.position.is_none()
                    || !session.visible(now)
                    || (session.pid.is_some() && session.alive != Some(true)))
            {
                continue;
            }
            let covered = |dismiss| {
                if let Some(row) = live
                    && (session.position.is_none()
                        || row.superseded(session)
                        || !row.matches_event(session))
                {
                    let (times, _) = self.memory.parts(dismiss);
                    return times
                        .get(key)
                        .is_some_and(|t| *t >= row.activity_ms().unwrap_or_default() / 1000);
                }
                self.memory.covered(key, session, dismiss)
            };
            rows.push(Visible {
                host,
                id,
                session,
                live,
                connection: self.connections.get(host),
                ack: covered(false),
                hidden: covered(true),
            });
        }
        rows
    }
}

fn live_state(row: &LiveRow) -> State {
    if row.needs_input || row.status == "needs_you" {
        State::Waiting
    } else if row.status == "busy" {
        State::Running
    } else {
        State::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(id: &str, status: &str, needs: bool) -> LiveRow {
        LiveRow {
            host: "office".into(),
            session_id: id.into(),
            runtime: "claude".into(),
            title: "Live title".into(),
            status: status.into(),
            needs_input: needs,
            cwd: "/tmp/work".into(),
            pane_id: "%1".into(),
            updated_at: Some(1_000_000),
            ..Default::default()
        }
    }

    #[test]
    fn two_runtimes_with_one_id_on_one_host_are_never_live_targets() {
        let mut store = Store::default();
        let codex = LiveRow {
            runtime: "codex".into(),
            pane_id: "%2".into(),
            ..live("dup", "busy", false)
        };
        store.reduce(Action::Live(
            "office".into(),
            vec![
                live("dup", "busy", false),
                codex,
                live("solo", "idle", false),
            ],
        ));
        // The shared checkpoint key cannot tell them apart, so neither row may bind a pane.
        assert!(!store.live.contains_key("office/dup"));
        assert!(store.live.contains_key("office/solo"));
    }

    #[test]
    fn live_only_session_is_visible() {
        let mut store = Store {
            local: "laptop".into(),
            ..Default::default()
        };
        store.reduce(Action::Live(
            "office".into(),
            vec![live("a", "busy", false)],
        ));
        let rows = store.visible(1_000_001);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host, "office");
        assert_eq!(rows[0].session.state, State::Running);
        assert!(rows[0].live.is_some());
    }

    #[test]
    fn live_status_overlays_logged_title_without_mutating_history() {
        let mut store = Store {
            local: "laptop".into(),
            ..Default::default()
        };
        let event: Event = serde_json::from_str(
            r#"{"ts":1000,"event":"Stop","session":"a","title":"Event title","cwd":"/tmp/event"}"#,
        )
        .unwrap();
        store.reduce(Action::Event(
            "laptop".into(),
            Box::new(event),
            Position {
                file: "x".into(),
                offset: 1,
            },
        ));
        store.reduce(Action::Live(
            "laptop".into(),
            vec![live("a", "busy", false)],
        ));
        let rows = store.visible(1_000_001);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].live.unwrap().status, "busy");
        assert_eq!(rows[0].session.state, State::Idle);
        assert_eq!(rows[0].session.title, "Event title");
    }

    #[test]
    fn dismissed_session_is_hidden() {
        let mut store = Store {
            local: "laptop".into(),
            ..Default::default()
        };
        store.reduce(Action::Live(
            "laptop".into(),
            vec![live("a", "busy", false)],
        ));
        store.reduce(Action::Dismiss("laptop/a".into(), 1_000_001, None));
        assert!(store.visible(1_000_002).is_empty());
    }

    #[test]
    fn checkpoint_round_trip() {
        let mut store = Store {
            local: "laptop".into(),
            ..Default::default()
        };
        store.reduce(Action::Live(
            "laptop".into(),
            vec![live("a", "busy", false)],
        ));
        store.reduce(Action::Ack("laptop/a".into(), 1_000_001, None));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        store.save(&path).unwrap();
        let mut restored = Store::load(&path).unwrap();
        assert!(restored.visible(1_000_002).is_empty());
        restored.reduce(Action::Live(
            "laptop".into(),
            vec![live("a", "idle", false)],
        ));
        let rows = restored.visible(1_000_002);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].ack);
    }
}
