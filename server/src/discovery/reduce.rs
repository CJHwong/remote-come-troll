//! Parent events own phase and terminal identity. Receipts cover one ask, even for events in the same second.
use super::{integer, string, timestamp};
use serde_json::Value;
use std::collections::HashMap;

use agent_stat_session::{Position, State as Phase};

#[derive(Clone, Default, Debug)]
pub(in crate::discovery) struct Event {
    pub id: String,
    pub agent: String,
    pub kind: String,
    pub ts: f64,
    pub pid: i32,
    pub pid_ts: f64,
    pub cwd: String,
    pub agent_home: String,
    pub transcript_path: String,
    pub tmux: String,
    pub title: String,
    phase: Phase,
    activity: bool,
    terminated: bool,
    started: String,
    blocking: &'static str,
    children: HashMap<String, f64>,
    position: Option<Position>,
    ask: Option<Position>,
    ack: Option<Position>,
    ask_ts: f64,
    open_turn: Option<String>,
}
impl Event {
    pub(super) fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }
    pub fn ended(&self) -> bool {
        self.terminated
    }
    pub fn needs_input(&self) -> bool {
        !self.blocking.is_empty()
    }
    pub fn input_detail(&self) -> &str {
        self.blocking
    }
    pub fn attention_ts(&self) -> f64 {
        self.ask_ts
    }
    pub fn attention_position(&self) -> Option<(&str, u64)> {
        self.ask.as_ref().map(Position::parts)
    }
    pub fn acknowledged(&self, seen: Option<(&str, u64)>) -> bool {
        let Some(ask) = &self.ask else {
            return false;
        };
        self.ack.as_ref().is_some_and(|p| p.covers(ask.parts()))
            || seen.is_some_and(|p| p >= ask.parts())
    }
    pub fn state(&self, now: f64, seen: Option<(&str, u64)>) -> &'static str {
        match self.phase {
            Phase::Running => "working",
            Phase::Idle
                if self
                    .children
                    .values()
                    .any(|ts| now - ts < agent_stat_session::SUBAGENT_TTL_SECONDS as f64) =>
            {
                "working"
            }
            Phase::Idle if self.acknowledged(seen) => "idle",
            Phase::Idle => "done",
            Phase::Starting => "idle",
            Phase::Waiting => "waiting",
            Phase::Failed => "failed",
            Phase::Interrupted => "interrupted",
            Phase::Ended => "closed",
        }
    }
    pub fn mapped(&self) -> Option<(&'static str, &'static str)> {
        if self.needs_input() {
            return Some(("needs_you", self.blocking));
        }
        let now = chrono::Utc::now().timestamp() as f64;
        match self.state(now, None) {
            "working" => Some(("busy", "")),
            "done" => Some(("idle", "finished")),
            "idle" => Some(("idle", "")),
            "failed" => Some(("idle", "failed")),
            "interrupted" => Some(("idle", "interrupted")),
            _ => None,
        }
    }
    pub(super) fn acknowledge(&mut self, record: &Value) {
        let file = string(record, "file");
        let Some(offset) = record["offset"].as_u64().filter(|n| *n > 0) else {
            return;
        };
        if file.is_empty() || file.contains(['/', '\\']) {
            return;
        }
        let next = Position {
            file: file.into(),
            offset,
        };
        if self.ack.as_ref().is_none_or(|old| old < &next) {
            self.ack = Some(next);
        }
    }
    pub(super) fn fold(&mut self, r: &Value, file: &str, end: u64) {
        if self
            .position
            .as_ref()
            .is_some_and(|p| p.covers((file, end)))
        {
            return;
        }
        let kind = string(r, "event");
        let ts = timestamp(r);
        let child = string(r, "agent_id");
        if !child.is_empty() {
            match kind {
                "SubagentStart" => {
                    self.children.insert(child.into(), ts);
                }
                "SubagentStop" => {
                    self.children.remove(child);
                }
                _ => return,
            }
            self.ts = self.ts.max(ts);
            self.position = Some(Position {
                file: file.into(),
                offset: end,
            });
            return;
        }
        self.copy_identity(r, ts);
        self.ts = self.ts.max(ts);
        self.children.retain(|_, started| {
            self.ts - *started < agent_stat_session::SUBAGENT_TTL_SECONDS as f64
        });
        let previous = self.phase;
        let closing = matches!(kind, "SessionEnd" | "RunEnd");
        let mut asks = matches!(
            kind,
            "Stop" | "StopFailure" | "PermissionRequest" | "Notification"
        );
        self.phase = previous.after(kind, &self.agent, self.activity);
        if closing && self.phase == Phase::Failed && previous != Phase::Failed {
            asks = true;
        }
        if kind == "RunEnd" {
            self.children.clear();
        }
        self.blocking = match kind {
            "PermissionRequest" => "permission",
            "Notification" => match string(r, "notification_type") {
                "permission_prompt" | "sandbox_request" => "permission",
                "dialog_open" => "dialog open",
                "worker_request" => "worker request",
                _ => self.blocking,
            },
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Stop"
            | "StopFailure" | "Interrupt" | "SessionEnd" | "RunEnd" => "",
            _ => self.blocking,
        };
        self.activity |= !closing;
        if closing || matches!(kind, "SessionStart" | "UserPromptSubmit" | "PreToolUse") {
            self.terminated = closing;
        }
        self.kind = kind.into();
        let pos = Position {
            file: file.into(),
            offset: end,
        };
        self.position = Some(pos.clone());
        let turn = r["turn"].as_str();
        if asks {
            if kind == "Notification" && turn.is_some() && turn == self.open_turn.as_deref() {
                return;
            }
            self.ask = Some(pos);
            self.ask_ts = ts;
            self.open_turn = turn.map(String::from);
        } else {
            self.open_turn = None;
        }
    }
    fn copy_identity(&mut self, r: &Value, ts: f64) {
        let start = string(r, "agent_start")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(pid) = integer(r, "agent_pid")
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n > 0)
        {
            if self.pid != pid
                || (!start.is_empty() && !self.started.is_empty() && self.started != start)
            {
                self.children.clear();
                self.started.clear();
                self.agent_home.clear();
                self.transcript_path.clear();
                self.tmux.clear();
            }
            self.pid = pid;
            self.pid_ts = ts;
        }
        if !start.is_empty() {
            self.started = start;
        }
        // Metadata belongs to this parent process; child hooks and sparse notifications cannot replace it.
        if self.pid > 0 && integer(r, "agent_pid") == Some(i64::from(self.pid)) {
            for (key, dest) in [
                ("agent_home", &mut self.agent_home),
                ("transcript_path", &mut self.transcript_path),
            ] {
                let text = string(r, key);
                if std::path::Path::new(text).is_absolute()
                    && !text.contains(['\0', '\n', '\r'])
                    && !std::path::Path::new(text)
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    *dest = text.into();
                }
            }
        }
        for (key, value) in [
            ("agent", &mut self.agent),
            ("cwd", &mut self.cwd),
            ("tmux", &mut self.tmux),
            ("title", &mut self.title),
        ] {
            let text = string(r, key);
            if !text.is_empty() {
                *value = text.into();
            }
        }
    }
}
