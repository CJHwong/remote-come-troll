//! Fast lookup for discovery. Only the shared session reducer folds hook records.
use rc_troll_session::{Position, Session, State};
use std::ops::Deref;

#[derive(Clone, Default, Debug)]
pub(in crate::discovery) struct Event {
    pub id: String,
    pub pid: i32,
    pub ts: f64,
    pub pid_ts: f64,
    pub tmux: String,
    pub session: Session,
}

impl Deref for Event {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}

impl Event {
    pub fn from_session(id: &str, session: Session) -> Self {
        Self {
            id: id.into(),
            pid: session.pid.unwrap_or(0),
            ts: session.last as f64,
            pid_ts: session.pid_ts as f64,
            tmux: session.pane.clone(),
            session,
        }
    }
    pub fn ended(&self) -> bool {
        self.terminated
    }
    pub fn needs_input(&self) -> bool {
        !self.blocking.is_empty()
    }
    pub fn input_detail(&self) -> &str {
        &self.blocking
    }
    #[cfg(test)]
    pub fn attention_ts(&self) -> f64 {
        self.asked as f64
    }
    pub fn attention_position(&self) -> Option<(&str, u64)> {
        self.ask_position.as_ref().map(Position::parts)
    }
    pub fn acknowledged(&self, seen: Option<(&str, u64)>) -> bool {
        self.attention_position().is_some_and(|p| {
            self.session
                .acknowledged
                .as_ref()
                .is_some_and(|ack| ack.covers(p))
                || seen.is_some_and(|end| end >= p)
        })
    }
    pub fn state(&self, now: f64, seen: Option<(&str, u64)>) -> &'static str {
        if self.busy_at(now as i64) {
            return "working";
        }
        if self.session.state == State::Idle && self.acknowledged(seen) {
            return "idle";
        }
        self.session.state.label()
    }
    pub fn mapped(&self) -> Option<(&'static str, &str)> {
        if self.needs_input() {
            return Some(("needs_you", &self.blocking));
        }
        match self.state(crate::discovery::now_secs(), None) {
            "working" => Some(("busy", "")),
            "done" => Some(("idle", "finished")),
            "idle" => Some(("idle", "")),
            "failed" => Some(("idle", "failed")),
            "interrupted" => Some(("idle", "interrupted")),
            _ => None,
        }
    }
}
