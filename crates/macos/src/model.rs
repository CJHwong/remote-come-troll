use crate::i18n::{t, tf};
use crate::navigation::Target;
use rc_troll_server::{Desktop, Session};
pub use rc_troll_session::Accent;
use rc_troll_session::{Action, Position, State, duration};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub groups: Vec<Group>,
    pub attention: usize,
    pub empty_hint: Option<String>,
}
impl Snapshot {
    pub fn working(&self) -> bool {
        self.groups
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| row.working)
    }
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
    /// The host name the web console uses, before route labels map Local to this Mac.
    pub web_host: String,
    pub agent: String,
    pub folder: String,
    pub title: Option<String>,
    pub tab: Option<String>,
    pub detail: String,
    pub detail_primary: bool,
    pub age: String,
    pub accent: Accent,
    pub working: bool,
    /// Background tasks that run while the agent does not.
    pub tasks: u32,
    pub target: Target,
    key: String,
    timestamp: i64,
    position: Option<Position>,
}

pub struct Model {
    pub events: PathBuf,
    pub local: String,
    pub routes: crate::Routes,
    pub live_connections: BTreeMap<String, String>,
    pub desktop: Desktop,
}
impl Model {
    pub fn new(desktop: Desktop) -> Self {
        let settings = crate::settings().expect("menu configuration");
        Self {
            events: settings.events.clone(),
            local: rc_troll_server::hostname(&settings.events),
            routes: settings.peers.routes(None),
            live_connections: BTreeMap::new(),
            desktop,
        }
    }
    pub fn acknowledge(&self, row: &Row) -> io::Result<()> {
        self.desktop.mark(Action::Ack(
            row.key.clone(),
            row.timestamp,
            row.position.clone(),
        ))
    }
    pub fn dismiss(&self, row: &Row) -> io::Result<()> {
        self.desktop.mark(Action::Dismiss(
            row.key.clone(),
            row.timestamp,
            row.position.clone(),
        ))
    }
    fn route_host(&self, host: &str) -> String {
        if host == "Local" {
            return self.local.clone();
        }
        self.routes
            .iter()
            .find(|(_, route)| route.tab == host)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| host.to_owned())
    }
    pub fn refresh(&self, force: bool) -> Snapshot {
        self.build(self.desktop.rows(force), now())
    }
    fn build(&self, sessions: Vec<Session>, now: i64) -> Snapshot {
        let mut visible = Vec::new();
        let mut connections = self.live_connections.clone();
        for s in sessions {
            let local = s.host == "Local";
            let host = self.route_host(&s.host);
            if !local {
                connections.insert(host.clone(), s.connection.clone());
            }
            let history = s.history.as_ref();
            let rc_troll_session::Receipt {
                at: updated,
                position,
            } = s.receipt();
            let title =
                (!s.title.is_empty()).then(|| s.title.chars().take(200).collect::<String>());
            let prompt = s.needs_input && (local || s.connection == "connected");
            let needs = prompt || s.status == "needs_you";
            let working = !prompt && s.status == "busy";
            let tasks = if working { 0 } else { s.tasks() };
            let accent = match s.dot() {
                _ if prompt => Accent::Yellow,
                "failed" => Accent::Orange,
                "interrupted" => Accent::Purple,
                "closed" => Accent::Secondary,
                _ if needs => Accent::Red,
                _ if working => Accent::Green,
                _ => Accent::Blue,
            };
            let state = match s.dot() {
                "closed" => State::Ended,
                "failed" => State::Failed,
                _ if needs => State::Waiting,
                _ if working => State::Running,
                _ => State::Idle,
            };
            let target = Target {
                host: host.clone(),
                local,
                folder: history
                    .filter(|h| !h.launch.is_empty())
                    .map(|h| h.launch.clone())
                    .unwrap_or_else(|| s.cwd.clone()),
                title: title.clone().unwrap_or_default(),
                tty: history.map(|h| h.tty.clone()).unwrap_or_default(),
                pid: (s.agent_pid > 0).then_some(s.agent_pid),
                started: history.map(|h| h.started.clone()).unwrap_or_default(),
                term: history.map(|h| h.term.clone()).unwrap_or_default(),
                pane: s.pane_id.clone(),
                socket: history
                    .filter(|h| h.pane == s.pane_id)
                    .map(|h| h.socket.clone())
                    .unwrap_or_default(),
                alive: Some(true),
                refusal: (!local && s.connection != "connected").then(|| {
                    tf(
                        "no live status from {host}, so its pane may hold another run",
                        &[("host", &host)],
                    )
                }),
            };
            let row = Row {
                key: format!("{}/{}", s.host, s.session_id),
                id: s.session_id,
                host,
                web_host: s.host.clone(),
                agent: s.runtime,
                folder: Path::new(&s.cwd)
                    .file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or(&s.cwd)
                    .into(),
                title: title.clone(),
                tab: title,
                detail: if prompt {
                    let detail = detail_text(&s.status_detail);
                    let ask = if detail.is_empty() {
                        t("Needs you").into()
                    } else {
                        tf("Needs you · {detail}", &[("detail", detail)])
                    };
                    joined(ask, running(tasks))
                } else if s.status_detail.is_empty() {
                    joined(running(tasks), s.title)
                } else {
                    joined(running(tasks), detail_text(&s.status_detail).to_string())
                },
                detail_primary: needs || s.status == "idle",
                age: age_text(now - updated),
                accent,
                working,
                tasks,
                target,
                timestamp: updated,
                position,
            };
            visible.push((
                if needs {
                    0
                } else if working {
                    1
                } else {
                    2
                },
                state,
                row,
            ));
        }
        group_rows(visible, connections, self.events.exists())
    }
}

/// The age of an event in the compact form of `duration`, with a localized unit.
fn age_text(seconds: i64) -> String {
    let raw = duration(seconds);
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    match unit {
        "s" => tf("{seconds}s", &[("seconds", number)]),
        "m" => tf("{minutes}m", &[("minutes", number)]),
        "h" => tf("{hours}h", &[("hours", number)]),
        "d" => tf("{days}d", &[("days", number)]),
        _ => raw,
    }
}

/// The two fixed status details from the session scanner. Any other detail comes from the agent.
fn detail_text(detail: &str) -> &str {
    match detail {
        "finished" => t("finished"),
        "input needed" => t("input needed"),
        other => other,
    }
}

fn running(tasks: u32) -> String {
    match tasks {
        0 => String::new(),
        1 => t("1 task running").into(),
        count => tf("{count} tasks running", &[("count", &count.to_string())]),
    }
}

fn joined(first: String, second: String) -> String {
    match (first.is_empty(), second.is_empty()) {
        (true, _) => second,
        (_, true) => first,
        _ if crate::i18n::current() == crate::i18n::Lang::ZhTw => format!("{first}，{second}"),
        _ => format!("{first}, {second}"),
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
            t("No sessions to show.")
        } else {
            t("No events directory yet.\nOpen Settings → Integrations to set up your agents.")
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
        crate::i18n::tf(
            "pane {pane} is shared by {count} sessions on {host}",
            &[
                ("pane", &t.pane),
                ("count", &count.to_string()),
                ("host", &t.host),
            ],
        )
    })
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_uses_shared_attention_and_preserves_the_route_and_receipt() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = rc_troll_config::Config::default();
        // Desktop::new creates the private trust store; never point a test at
        // the literal "~" path or the real home directory.
        config.agents.state_dir = directory.path().into();
        let mut routes = crate::Routes::new();
        routes.insert(
            "workstation".into(),
            rc_troll_config::Route {
                tab: "office".into(),
                ..Default::default()
            },
        );
        let model = Model {
            events: PathBuf::new(),
            local: "desk".into(),
            routes,
            live_connections: BTreeMap::new(),
            desktop: Desktop::new(config, false).unwrap(),
        };
        let pos = Position {
            file: "day".into(),
            offset: 4,
        };
        let mut history = rc_troll_session::Session::default();
        history.position = Some(pos.clone());
        let row = Session {
            session_id: "a".into(),
            host: "office".into(),
            history: Some(history),
            updated_at: Some(97_000),
            status_updated_at: Some(20_000),
            status: "needs_you".into(),
            needs_input: false,
            connection: "connected".into(),
            ..Default::default()
        };
        let mut prompt = row.clone();
        prompt.status = "idle".into();
        prompt.needs_input = true;
        let alert = model.build(vec![prompt], 99);
        assert_eq!(alert.groups[0].rows[0].accent, Accent::Yellow);
        assert_eq!(alert.attention, 1);
        let view = model.build(vec![row], 99);
        assert_eq!(view.attention, 1);
        let item = &view.groups[0].rows[0];
        assert_eq!(item.target.host, "workstation");
        assert_eq!(item.key, "office/a");
        assert_eq!(item.age, "2s");
        assert_eq!(item.position.as_ref(), Some(&pos));
        assert_eq!(item.accent, Accent::Red);
        assert_eq!(item.tasks, 0);

        let mut running = rc_troll_session::Session::default();
        running.tasks = 2;
        let mut rests = Session {
            session_id: "a".into(),
            host: "office".into(),
            history: Some(running),
            status_detail: "finished".into(),
            ..Default::default()
        };
        let item = model
            .build(vec![rests.clone()], 99)
            .groups
            .remove(0)
            .rows
            .remove(0);
        assert_eq!(item.tasks, 2);
        assert_eq!(item.detail, "2 tasks running, finished");
        rests.connection = "connected".into();
        rests.needs_input = true;
        let item = model
            .build(vec![rests.clone()], 99)
            .groups
            .remove(0)
            .rows
            .remove(0);
        assert_eq!(item.detail, "Needs you · finished, 2 tasks running");
        rests.needs_input = false;
        rests.status = "busy".into();
        let item = model.build(vec![rests], 99).groups.remove(0).rows.remove(0);
        assert_eq!(
            (item.tasks, item.working),
            (0, true),
            "work hides the count"
        );
    }
}
