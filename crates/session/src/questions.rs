//! Codex can continue a turn while questions are on screen. The async tool's
//! return acknowledges delivery. Replies arrive separately as user submissions.
use serde::{Deserialize, Serialize};

const ASYNC: &str = "request_user_input_async";
const SYNC: &str = "request_user_input";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Questions {
    turn: Option<String>,
    outstanding: u32,
    synchronous: bool,
}

impl Questions {
    fn opens(agent: &str, event: &str, tool: Option<&str>) -> bool {
        agent == "codex" && event == "PreToolUse" && matches!(tool, Some(ASYNC | SYNC))
    }

    pub fn pending(&self) -> bool {
        self.outstanding > 0 || self.synchronous
    }

    /// Returns true only for a new ask, so background work cannot move its
    /// acknowledgement marker. No prompt, choices or answers are needed.
    pub fn update(
        &mut self,
        agent: &str,
        event: &str,
        tool: Option<&str>,
        turn: Option<&str>,
        count: u32,
    ) -> bool {
        let opened = Self::opens(agent, event, tool);
        if !opened && !self.pending() {
            return false;
        }
        let new_turn = self
            .turn
            .as_deref()
            .zip(turn)
            .is_some_and(|(old, new)| old != new);
        if agent != "codex"
            || matches!(
                event,
                "SessionStart" | "Stop" | "StopFailure" | "Interrupt" | "SessionEnd" | "RunEnd"
            )
            || (new_turn && matches!(event, "UserPromptSubmit" | "PreToolUse"))
        {
            *self = Self::default();
        }
        if opened {
            self.turn = turn.map(str::to_owned);
            if tool == Some(ASYNC) {
                self.outstanding = self.outstanding.saturating_add(count.max(1));
            } else {
                self.synchronous = true;
            }
        } else if event == "UserPromptSubmit" {
            self.outstanding = self.outstanding.saturating_sub(1);
            self.synchronous = false;
        } else if event == "PostToolUse" && tool == Some(SYNC) && !new_turn {
            self.synchronous = false;
        }
        if !self.pending() {
            self.turn = None;
        }
        opened
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_replies_consume_one_request_each_and_reset_on_turn_changes() {
        let mut q = Questions::default();
        for _ in 0..2 {
            assert!(q.update("codex", "PreToolUse", Some(ASYNC), Some("a"), 1));
            assert!(!q.update("codex", "PostToolUse", Some(ASYNC), Some("a"), 1));
        }
        q.update("codex", "UserPromptSubmit", None, Some("a"), 1);
        assert!(q.pending());
        q.update("codex", "UserPromptSubmit", None, Some("a"), 1);
        assert!(!q.pending());
        for _ in 0..2 {
            q.update("codex", "PreToolUse", Some(ASYNC), Some("a"), 1);
        }
        q.update("codex", "UserPromptSubmit", None, Some("b"), 1);
        assert!(!q.pending());
    }

    #[test]
    fn one_async_call_with_several_questions_needs_one_reply_each() {
        let mut q = Questions::default();
        assert!(q.update("codex", "PreToolUse", Some(ASYNC), Some("a"), 2));
        assert!(!q.update("codex", "PostToolUse", Some(ASYNC), Some("a"), 1));
        assert!(q.pending());
        q.update("codex", "UserPromptSubmit", None, Some("a"), 1);
        assert!(
            q.pending(),
            "the first answer must keep the next question open"
        );
        q.update("codex", "UserPromptSubmit", None, Some("a"), 1);
        assert!(!q.pending());
    }

    #[test]
    fn only_codex_questions_wait_and_sync_returns_resolve_the_question() {
        let mut q = Questions::default();
        assert!(!q.update("claude", "PreToolUse", Some(ASYNC), None, 1));
        assert!(!q.update(
            "codex",
            "PreToolUse",
            Some("send_message_to_user_async"),
            None,
            1
        ));
        assert!(!q.pending());
        assert!(q.update("codex", "PreToolUse", Some(SYNC), None, 1));
        q.update("codex", "PostToolUse", Some("Bash"), None, 1);
        assert!(q.pending());
        q.update("codex", "PostToolUse", Some(SYNC), None, 1);
        assert!(!q.pending());
    }

    #[test]
    fn pending_questions_do_not_outlive_the_turn() {
        for event in [
            "SessionStart",
            "Stop",
            "StopFailure",
            "Interrupt",
            "SessionEnd",
            "RunEnd",
        ] {
            let mut q = Questions::default();
            q.update("codex", "PreToolUse", Some(ASYNC), None, 1);
            q.update("codex", event, None, None, 1);
            assert!(!q.pending(), "{event}");
        }
    }
}
