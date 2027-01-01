//! Parent-session lifecycle shared by the menu, sidebar, and web server.

use serde::{Deserialize, Serialize};

mod position;
pub use position::{Position, marker_parts, receipt_covers};
mod questions;
pub use questions::Questions;
mod session;
pub use session::{Accent, Event, Session, duration};
mod official;
pub use official::{Official, supersedes};
mod start;
pub use start::same_start;
mod store;
pub use store::{Action, FileCursor, LiveRow, Memory, Receipt, Store, Visible};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum State {
    #[default]
    Starting,
    Running,
    Waiting,
    Idle,
    Failed,
    Interrupted,
    Ended,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "idle",
            Self::Running => "working",
            Self::Waiting => "waiting",
            Self::Idle => "done",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Ended => "closed",
        }
    }

    pub fn after(self, event: &str, agent: &str, had_activity: bool) -> Self {
        match event {
            "SessionStart" => Self::Starting,
            "UserPromptSubmit" | "PreToolUse" => Self::Running,
            "PostToolUse" if self == Self::Waiting => Self::Running,
            "PermissionRequest" => Self::Waiting,
            "Stop" => Self::Idle,
            "StopFailure" => Self::Failed,
            "Interrupt" => Self::Interrupted,
            "SessionEnd" | "RunEnd" => {
                let unfinished = matches!(self, Self::Starting | Self::Running | Self::Waiting);
                if self == Self::Failed || (agent == "codex" && had_activity && unfinished) {
                    Self::Failed
                } else {
                    Self::Ended
                }
            }
            _ => self,
        }
    }
}

pub const SUBAGENT_TTL_SECONDS: i64 = 7200;

#[cfg(test)]
mod tests {
    use super::State::*;
    #[test]
    fn end_preserves_failures_and_distinguishes_an_unfinished_codex_turn() {
        assert_eq!(Running.after("RunEnd", "codex", true), Failed);
        assert_eq!(Idle.after("RunEnd", "codex", true), Ended);
        assert_eq!(Starting.after("RunEnd", "codex", false), Ended);
        assert_eq!(Failed.after("SessionEnd", "claude", true), Failed);
    }
}
