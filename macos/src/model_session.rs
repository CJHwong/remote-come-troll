use super::{Accent, Position, duration};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct Event {
    pub ts: i64,
    pub event: String,
    pub session: Option<String>,
    agent: Option<String>,
    agent_pid: Option<i32>,
    agent_start: Option<String>,
    cwd: Option<String>,
    title: Option<String>,
    tool: Option<String>,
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

pub(super) use agent_stat_session::State;

#[derive(Default)]
pub(super) struct Session {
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
    pub last: i64,
    pub asked: i64,
    pub position: Option<Position>,
    pub ask_position: Option<Position>,
    pub state: State,
    pub alive: Option<bool>,
    pub gone: Option<i64>,
    pub activity: bool,
    source: Option<String>,
    tool: Option<String>,
    tool_start: Option<i64>,
    message: Option<String>,
    open_turn: Option<String>,
    subagents: HashMap<String, i64>,
}

fn copy_text(target: &mut String, value: Option<String>) {
    if let Some(value) = value.filter(|s| !s.is_empty()) {
        *target = value;
    }
}

impl Session {
    pub fn apply(&mut self, e: Event, pos: Position) {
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
            let new_start = e
                .agent_start
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !self.started.is_empty() && s != &self.started);
            if self.pid != Some(pid) || new_start {
                self.launch.clear();
                self.tty.clear();
                self.pane.clear();
                self.socket.clear();
                self.started.clear();
                self.term.clear();
                self.subagents.clear();
            }
            self.pid = Some(pid);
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
        }
        let previous = self.state;
        self.state = previous.after(&e.event, &self.agent, self.activity);
        let mut asks = matches!(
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
                self.clear_tool();
            }
            "SessionEnd" | "RunEnd" => {
                if self.agent == "codex"
                    && self.activity
                    && matches!(previous, State::Starting | State::Running | State::Waiting)
                {
                    self.message = None;
                    self.asked = e.ts;
                    asks = e.event == "SessionEnd";
                }
                if e.event == "RunEnd" {
                    self.subagents.clear();
                }
                self.clear_tool();
            }
            _ => {}
        }
        if !matches!(e.event.as_str(), "SessionEnd" | "RunEnd") {
            self.activity = true;
        }
        self.position = Some(pos.clone());
        if asks {
            self.asked = e.ts;
            if e.event == "Notification" && e.turn.is_some() && e.turn == self.open_turn {
                return;
            }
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
            .retain(|_, ts| now - *ts < agent_stat_session::SUBAGENT_TTL_SECONDS);
    }
    pub fn reap(&mut self, running: bool, now: i64) {
        self.alive = Some(running);
        if running {
            self.gone = None;
        } else if self.gone.is_none() {
            self.gone = Some(if now - self.last > 60 { self.last } else { now });
        }
    }
    pub fn visible(&self, now: i64) -> bool {
        let age = now - self.last;
        if age > 86400 && self.alive != Some(true) {
            return false;
        }
        match self.state {
            State::Failed => age <= 43200,
            State::Ended | State::Interrupted => age <= 10,
            _ => self.gone.is_none_or(|t| now - t <= 60),
        }
    }
    pub fn busy(&self) -> bool {
        self.state == State::Running || (self.state == State::Idle && !self.subagents.is_empty())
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
