use crate::{Position, Questions, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Accent {
    Yellow,
    Red,
    Blue,
    Green,
    Orange,
    Purple,
    Secondary,
}

pub fn duration(seconds: i64) -> String {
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

#[derive(Deserialize)]
pub struct Event {
    #[serde(deserialize_with = "timestamp")]
    pub ts: i64,
    pub event: String,
    pub session: Option<String>,
    pub agent: Option<String>,
    agent_home: Option<String>,
    transcript_path: Option<String>,
    notification_type: Option<String>,
    agent_pid: Option<i32>,
    agent_start: Option<String>,
    cwd: Option<String>,
    title: Option<String>,
    tool: Option<String>,
    questions: Option<u32>,
    tasks: Option<u32>,
    source: Option<String>,
    message: Option<String>,
    tmux: Option<String>,
    tmux_socket: Option<String>,
    tty: Option<String>,
    term: Option<String>,
    turn: Option<String>,
    pub agent_id: Option<String>,
    pub file: Option<String>,
    pub offset: Option<u64>,
}

fn timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|t| t.is_finite())
        .map(|t| t as i64)
        .ok_or_else(|| serde::de::Error::custom("invalid timestamp"))
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Session {
    pub cwd: String,
    pub launch: String,
    pub agent: String,
    pub title: String,
    pub tty: String,
    pub term: String,
    pub pane: String,
    pub socket: String,
    pub pid: Option<i32>,
    pub started: String,
    pub pid_ts: i64,
    pub agent_home: String,
    pub transcript_path: String,
    pub blocking: String,
    pub terminated: bool,
    pub acknowledged: Option<Position>,
    pub kind: String,
    pub last: i64,
    // A reminder can arrive well after the last actual change of phase.
    pub phase_at: Option<i64>,
    /// When the main agent last asked. A background agent asks without a hook of its own.
    pub prompted_at: Option<i64>,
    pub asked: i64,
    pub position: Option<Position>,
    pub ask_position: Option<Position>,
    pub state: State,
    pub alive: Option<bool>,
    pub gone: Option<i64>,
    pub activity: bool,
    /// Background tasks that ran at the end of the last turn. The agent reports them only then.
    pub tasks: u32,
    source: Option<String>,
    tool: Option<String>,
    tool_start: Option<i64>,
    message: Option<String>,
    open_turn: Option<String>,
    questions: Questions,
    subagents: BTreeMap<String, i64>,
}

fn copy_text(target: &mut String, value: Option<String>) {
    if let Some(value) = value.filter(|s| !s.is_empty()) {
        *target = value;
    }
}

impl Session {
    pub fn apply(&mut self, e: Event, pos: Position) {
        if e.event == "Acknowledged" {
            if let (Some(file), Some(offset)) = (e.file, e.offset)
                && !file.is_empty()
                && !file.contains(['/', '\\'])
                && offset > 0
            {
                let receipt = Position { file, offset };
                if self.acknowledged.as_ref().is_none_or(|old| old < &receipt) {
                    self.acknowledged = Some(receipt);
                }
            }
            return;
        }
        if self.position.as_ref().is_some_and(|p| p >= &pos) {
            return;
        }
        if let Some(id) = e.agent_id.as_ref().filter(|id| !id.is_empty()) {
            match e.event.as_str() {
                "SubagentStart" => {
                    self.subagents.insert(id.clone(), e.ts);
                }
                "SubagentStop" => {
                    self.subagents.remove(id);
                }
                _ => return,
            }
            self.last = self.last.max(e.ts);
            self.position = Some(pos);
            return;
        }
        if let Some(pid) = e.agent_pid.filter(|p| *p > 0) {
            let new_start = e.agent_start.as_ref().is_some_and(|s| {
                !s.is_empty() && !self.started.is_empty() && !crate::same_start(&self.started, s)
            });
            if self.pid != Some(pid) || new_start {
                self.alive = None;
                self.gone = None;
                self.launch.clear();
                self.tty.clear();
                self.pane.clear();
                self.socket.clear();
                self.started.clear();
                self.agent_home.clear();
                self.transcript_path.clear();
                self.term.clear();
                self.subagents.clear();
                self.tasks = 0;
                self.questions = Questions::default();
            }
            self.pid = Some(pid);
            self.pid_ts = e.ts;
            for (text, dest) in [
                (e.agent_home, &mut self.agent_home),
                (e.transcript_path, &mut self.transcript_path),
            ] {
                if let Some(text) = text {
                    let path = std::path::Path::new(&text);
                    if path.is_absolute()
                        && !text.contains(['\0', '\n', '\r'])
                        && !path
                            .components()
                            .any(|c| matches!(c, std::path::Component::ParentDir))
                    {
                        *dest = text;
                    }
                }
            }
        }
        self.last = self.last.max(e.ts);
        copy_text(&mut self.started, e.agent_start);
        copy_text(&mut self.agent, e.agent);
        if let Some(cwd) = e.cwd.filter(|cwd| !cwd.is_empty()) {
            if self.launch.is_empty() {
                self.launch.clone_from(&cwd);
            }
            self.cwd = cwd;
        }
        copy_text(&mut self.title, e.title);
        copy_text(&mut self.tty, e.tty);
        copy_text(&mut self.term, e.term);
        copy_text(&mut self.pane, e.tmux);
        copy_text(&mut self.socket, e.tmux_socket);
        if let Some(m) = e.message.filter(|m| !m.is_empty()) {
            self.message = Some(m);
        } else if matches!(e.event.as_str(), "Stop" | "StopFailure") {
            // The words of an earlier turn are not the reply of this one.
            self.message = None;
        }
        match e.event.as_str() {
            "SessionEnd" | "RunEnd" => self.terminated = true,
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" => self.terminated = false,
            _ => {}
        }
        let blocked = !self.blocking.is_empty();
        match e.event.as_str() {
            "PermissionRequest" => self.blocking = "permission".into(),
            "Notification" => match e.notification_type.as_deref() {
                Some("permission_prompt" | "sandbox_request") => {
                    self.blocking = "permission".into()
                }
                Some("dialog_open") => self.blocking = "dialog open".into(),
                Some("worker_request") => self.blocking = "worker request".into(),
                _ => {}
            },
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Stop"
            | "StopFailure" | "Interrupt" | "SessionEnd" | "RunEnd" => self.blocking.clear(),
            _ => {}
        }
        let question = self.questions.update(
            &self.agent,
            &e.event,
            e.tool.as_deref(),
            e.turn.as_deref(),
            e.questions.unwrap_or(1),
        );
        if self.questions.pending() && self.blocking.is_empty() {
            self.blocking = "Waiting for your answer".into();
        }
        // Claude Code also starts the session again when it compacts inside a turn. The turn goes
        // on, and this says nothing about its phase, so a status that Claude published since the
        // last real hook still counts.
        let goes_on = self.state == State::Running
            && self.agent == "claude"
            && e.event == "SessionStart"
            && e.source.as_deref() == Some("compact");
        if !goes_on && (e.event != "Notification" || !self.blocking.is_empty()) {
            self.phase_at = Some(e.ts);
        }
        self.kind.clone_from(&e.event);
        let previous = self.state;
        self.state = if self.questions.pending() {
            State::Waiting
        } else if goes_on {
            previous
        } else {
            previous.after(&e.event, &self.agent, self.activity)
        };
        if self.state == State::Waiting && e.event != "Notification" {
            self.prompted_at = Some(e.ts);
        }
        let mut asks = question
            || matches!(
                e.event.as_str(),
                "Stop" | "StopFailure" | "PermissionRequest" | "Notification"
            );
        match e.event.as_str() {
            "SessionStart" => {
                self.source = e.source;
                self.clear_tool();
            }
            "UserPromptSubmit" => {
                self.clear_tool();
            }
            "PreToolUse" => {
                if e.tool.is_some() {
                    self.tool = e.tool;
                }
                self.tool_start = Some(e.ts);
            }
            "PostToolUse" => {
                self.clear_tool();
            }
            "Stop" => {
                self.tasks = e.tasks.unwrap_or_default();
                self.clear_tool();
            }
            "SessionEnd" | "RunEnd" => {
                if self.agent == "codex"
                    && self.activity
                    && matches!(previous, State::Starting | State::Running | State::Waiting)
                {
                    self.message = None;
                    asks = true;
                }
                if e.event == "RunEnd" {
                    self.subagents.clear();
                }
                self.tasks = 0;
                self.clear_tool();
            }
            _ => {}
        }
        if !matches!(e.event.as_str(), "SessionEnd" | "RunEnd") {
            self.activity = true;
        }
        self.position = Some(pos.clone());
        if asks {
            // A background agent can open a prompt after the turn ended. That is a new question,
            // and every other notification of the same turn repeats the old one.
            let opened = self.state == State::Idle && !blocked && !self.blocking.is_empty();
            let repeats = e.turn.is_some() && e.turn == self.open_turn && !opened;
            if e.event == "Notification" && repeats {
                return;
            }
            self.asked = e.ts;
            self.ask_position = Some(pos);
            self.open_turn = e.turn;
        } else {
            self.open_turn = None;
        }
    }
    fn clear_tool(&mut self) {
        self.tool = None;
        self.tool_start = None;
    }
    pub fn expire(&mut self, now: i64) {
        self.subagents
            .retain(|_, ts| now - *ts < crate::SUBAGENT_TTL_SECONDS);
    }
    pub fn reap(&mut self, running: bool, now: i64) {
        self.alive = Some(running);
        if running {
            self.gone = None;
        } else if self.gone.is_none() {
            self.gone = Some(if now - self.last > 60 { self.last } else { now });
        }
    }
    /// The start of the last reply, when the log holds it.
    pub fn reply(&self) -> Option<&str> {
        self.message.as_deref()
    }
    pub fn phase_time(&self) -> i64 {
        self.phase_at.unwrap_or_else(|| {
            // Old checkpoints only stored the last record, which may be a reminder.
            if self.kind == "Notification" && self.blocking.is_empty() {
                0
            } else {
                self.last
            }
        })
    }
    pub fn visible(&self, now: i64) -> bool {
        if self.terminated {
            return false;
        }
        if self.alive == Some(true) && self.state != State::Ended {
            return true;
        }
        let age = now - self.last;
        if age > 86400 {
            return false;
        }
        match self.state {
            State::Failed => age <= 43200,
            State::Ended | State::Interrupted => age <= 10,
            _ => self.gone.is_none_or(|t| now - t <= 60),
        }
    }
    /// Whether the agent works, or a subagent works on after the turn. An open prompt after the
    /// turn comes first, because a subagent can wait for its answer.
    pub fn busy_at(&self, now: i64) -> bool {
        self.state == State::Running
            || (self.state == State::Idle
                && self.blocking.is_empty()
                && self
                    .subagents
                    .values()
                    .any(|t| now - *t < crate::SUBAGENT_TTL_SECONDS))
    }
    pub fn busy(&self) -> bool {
        self.state == State::Running
            || (self.state == State::Idle && self.blocking.is_empty() && !self.subagents.is_empty())
    }
    fn vanished(&self) -> bool {
        self.alive == Some(false)
            && !matches!(
                self.state,
                State::Failed | State::Interrupted | State::Ended
            )
    }
    pub fn needs_attention(&self, ack: bool) -> bool {
        !ack && !self.vanished()
            && !self.busy()
            && matches!(self.state, State::Failed | State::Idle | State::Waiting)
    }
    pub fn accent(&self, ack: bool) -> Accent {
        if self.vanished() {
            return Accent::Secondary;
        }
        if !self.blocking.is_empty() {
            return Accent::Yellow;
        }
        if self.busy() {
            return Accent::Green;
        }
        match self.state {
            State::Failed => Accent::Orange,
            State::Interrupted => Accent::Purple,
            State::Ended => Accent::Secondary,
            State::Waiting | State::Idle if !ack => Accent::Red,
            _ => Accent::Blue,
        }
    }
    pub fn detail(&self, now: i64) -> String {
        if self.vanished() {
            return "process gone".into();
        }
        let count = self.subagents.len();
        let note = format!("{count} subagent{}", if count == 1 { "" } else { "s" });
        if count > 0 && self.state == State::Idle {
            return format!("{note}, turn finished");
        }
        if count > 0 && self.state == State::Running && self.tool.is_none() {
            return note;
        }
        let line = match self.state {
            State::Running => self
                .tool
                .as_ref()
                .zip(self.tool_start)
                .map(|(t, s)| format!("{t}, {}", duration(now - s)))
                .unwrap_or_else(|| "thinking".into()),
            State::Waiting if self.questions.pending() && self.blocking != "permission" => {
                self.blocking.clone()
            }
            State::Waiting => self
                .tool
                .as_ref()
                .map(|s| format!("permission: {s}"))
                .unwrap_or_else(|| "waiting on you".into()),
            State::Starting => match self.source.as_deref() {
                Some("resume") => "resumed",
                Some("clear") => "cleared",
                Some("compact") => "context compacted",
                _ => "ready",
            }
            .into(),
            State::Interrupted => "interrupted".into(),
            state => self
                .message
                .as_deref()
                .unwrap_or(match state {
                    State::Idle => "turn finished",
                    State::Failed => "API error",
                    _ => "ended",
                })
                .chars()
                .take(200)
                .collect(),
        };
        if count > 0 {
            format!("{line} ({note})")
        } else {
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ended_hides_after_the_grace() {
        let session = Session {
            state: State::Ended,
            last: 100,
            ..Default::default()
        };
        assert!(session.visible(110));
        assert!(!session.visible(111));
    }

    #[test]
    fn stopped_session_clears_after_the_grace() {
        let session = Session {
            state: State::Idle,
            last: 1_000,
            gone: Some(1_001),
            alive: Some(false),
            ..Default::default()
        };
        assert!(session.visible(1_050));
        assert!(!session.visible(1_200));
    }

    #[test]
    fn old_live_session_stays_visible() {
        let session = Session {
            state: State::Idle,
            last: 100,
            alive: Some(true),
            ..Default::default()
        };
        assert!(session.visible(100_000));
    }

    #[test]
    fn an_end_hides_the_thread_even_if_the_process_lives_on() {
        let session = Session {
            state: State::Ended,
            last: 100,
            alive: Some(true),
            ..Default::default()
        };
        assert!(!session.visible(100_000));
        let mut session = session;
        for (offset, kind, expected) in [
            (1, "SessionEnd", false),
            (2, "Notification", false),
            (3, "UserPromptSubmit", true),
            (4, "RunEnd", false),
        ] {
            let event =
                serde_json::from_value(serde_json::json!({"event":kind,"agent":"codex","ts":101}))
                    .unwrap();
            session.apply(
                event,
                Position {
                    file: "day".into(),
                    offset,
                },
            );
            assert_eq!(session.visible(101), expected, "{kind}");
        }
    }

    /// Claude Code compacts a full context in the middle of a turn and goes on with the work.
    #[test]
    fn only_a_compaction_inside_a_claude_turn_keeps_it_running() {
        let after = |agent: &str, before: &str, source: &str| {
            let mut session = Session::default();
            let events = [
                serde_json::json!({"event":before,"agent":agent,"ts":100}),
                serde_json::json!({"event":"SessionStart","agent":agent,"ts":200,"source":source}),
            ];
            for (offset, event) in (1..).zip(events) {
                let file = "day".into();
                session.apply(
                    serde_json::from_value(event).unwrap(),
                    Position { file, offset },
                );
            }
            session
        };
        let session = after("claude", "UserPromptSubmit", "compact");
        assert_eq!(session.state, State::Running);
        assert_eq!(session.detail(200), "thinking");
        // No hook tells about an interruption. A later compaction by hand must not hide the
        // idle status that Claude Code published in between.
        assert_eq!(session.phase_time(), 100);
        for (agent, before, source) in [
            ("claude", "Stop", "compact"),
            ("claude", "UserPromptSubmit", "resume"),
            // The recorder of Pi reports only a compaction by hand, which ends its work.
            ("pi", "PreToolUse", "compact"),
        ] {
            let session = after(agent, before, source);
            assert_eq!(session.state, State::Starting, "{agent} {before} {source}");
            assert_eq!(session.phase_time(), 200);
        }
    }

    #[test]
    fn running_tasks_last_until_a_later_stop_or_the_end_of_the_process() {
        let mut session = Session::default();
        let mut offset = 0;
        let mut apply = |event: serde_json::Value| {
            offset += 1;
            let file = "day".into();
            session.apply(
                serde_json::from_value(event).unwrap(),
                Position { file, offset },
            );
            session.tasks
        };
        let stop =
            |tasks: u32| serde_json::json!({"event":"Stop","ts":1,"agent_pid":7,"tasks":tasks});
        assert_eq!(apply(stop(2)), 2);
        assert_eq!(
            apply(serde_json::json!({"event":"UserPromptSubmit","ts":2,"agent_pid":7})),
            2,
            "a new turn does not end a task"
        );
        assert_eq!(apply(stop(1)), 1);
        assert_eq!(
            apply(serde_json::json!({"event":"Stop","ts":3,"agent_pid":7})),
            0,
            "a recorder that sends no number knows no task"
        );
        for end in [
            serde_json::json!({"event":"SessionStart","ts":4,"agent_pid":8}),
            serde_json::json!({"event":"SessionEnd","ts":4,"agent_pid":7}),
            serde_json::json!({"event":"RunEnd","ts":4}),
        ] {
            assert_eq!(apply(stop(3)), 3);
            assert_eq!(apply(end.clone()), 0, "{end}");
        }
    }
}
