//! The status that Claude Code publishes in its own session file.
//!
//! It changes when no hook runs, such as after an interruption or when a background task ends.
//! The menu, the web console and the sidebar all apply it with these rules.

use crate::{Session, State};

/// Whether the published status is later than the last hook event. Claude Code writes both at
/// nearly the same time, so a small difference does not count.
pub fn supersedes(published_ms: i64, hook_seconds: i64) -> bool {
    published_ms > hook_seconds.saturating_mul(1000).saturating_add(1500)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Official {
    Busy,
    Waiting,
    Idle,
    /// The agent is idle, but a background shell still runs.
    Shell,
}

impl Official {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "busy" => Some(Self::Busy),
            "waiting" | "needs_you" => Some(Self::Waiting),
            "idle" => Some(Self::Idle),
            "shell" => Some(Self::Shell),
            _ => None,
        }
    }

    pub fn rests(self) -> bool {
        matches!(self, Self::Idle | Self::Shell)
    }

    /// Whether a prompt is still open after a turn that ended later. A background agent asks while
    /// the main agent goes on, and the hooks of that turn say nothing about the prompt. `read_ms`
    /// is when the file was read. Only a read after the turn shows that the prompt outlived it.
    pub fn outlives(self, published_ms: i64, read_ms: i64, session: &Session) -> bool {
        self == Self::Waiting
            && published_ms > 0
            && matches!(session.state, State::Idle | State::Starting)
            && session.blocking.is_empty()
            && supersedes(read_ms, session.phase_time())
    }

    /// The number of background tasks to show. The hook counts them only when a turn ends. This
    /// status also knows that a shell runs, and later that the last one ended.
    pub fn tasks(self, session: &Session, published_ms: i64) -> u32 {
        match self {
            Self::Shell => session.tasks.max(1),
            Self::Idle if supersedes(published_ms, session.phase_time()) => 0,
            _ => session.tasks,
        }
    }

    /// The phase when this status is later than every hook event. A finished turn stays
    /// finished, because an idle agent does not mean that a person read its reply.
    pub fn phase(self, session: &Session) -> State {
        match self {
            Self::Busy => State::Running,
            Self::Waiting => State::Waiting,
            Self::Idle | Self::Shell if session.state == State::Idle => State::Idle,
            Self::Idle | Self::Shell => State::Starting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_shell_counts_until_the_agent_reports_that_it_ended() {
        let mut session = Session::default();
        session.state = State::Idle;
        session.phase_at = Some(100);
        session.tasks = 2;
        assert_eq!(Official::Shell.tasks(&session, 100_400), 2);
        assert_eq!(
            Official::Idle.tasks(&session, 100_400),
            2,
            "the same moment"
        );
        assert_eq!(Official::Idle.tasks(&session, 130_000), 0);
        session.tasks = 0;
        assert_eq!(Official::Shell.tasks(&session, 100_400), 1);
    }

    #[test]
    fn a_prompt_of_a_background_agent_outlives_a_later_turn() {
        let mut session = Session::default();
        session.state = State::Idle;
        session.phase_at = Some(200);
        let outlives = |session: &Session, read| Official::Waiting.outlives(100_000, read, session);
        assert!(outlives(&session, 210_000));
        assert!(!outlives(&session, 195_000), "read before the turn ended");
        assert!(!Official::Busy.outlives(100_000, 210_000, &session));
        assert!(!Official::Waiting.outlives(0, 210_000, &session), "no time");
        session.state = State::Starting;
        assert!(outlives(&session, 210_000), "compacted while idle");
        session.blocking = "permission".into();
        assert!(!outlives(&session, 210_000), "the log has the prompt");
        session.blocking.clear();
        for state in [State::Running, State::Ended] {
            session.state = state;
            assert!(!outlives(&session, 210_000), "{state:?}");
        }
    }

    #[test]
    fn an_idle_agent_does_not_clear_an_unread_reply() {
        let mut session = Session::default();
        session.state = State::Idle;
        assert_eq!(Official::Idle.phase(&session), State::Idle);
        session.state = State::Running;
        assert_eq!(Official::Idle.phase(&session), State::Starting);
        assert_eq!(Official::Waiting.phase(&session), State::Waiting);
    }
}
