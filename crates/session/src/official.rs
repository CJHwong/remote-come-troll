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

/// Whether the published prompt is the last one of the main agent. The hook has whole seconds.
fn prompted(published_ms: i64, session: &Session) -> bool {
    session
        .prompted_at
        .is_some_and(|at| (published_ms - at * 1000 - 500).abs() <= 2000)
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

    /// Whether a prompt is still open after a later hook. A background agent asks while the main
    /// agent goes on, and the hooks of the main agent say nothing about the prompt. `read_ms` is
    /// when the file was read.
    pub fn outlives(self, published_ms: i64, read_ms: i64, session: &Session) -> bool {
        if self != Self::Waiting || published_ms <= 0 {
            return false;
        }
        // Claude Code leaves this status at once after the answer. A read from before the last
        // hook can thus only show a closed prompt of the main agent, and that one has its own
        // hook. A wait for the next read would change the row for a moment at each hook.
        let open = supersedes(read_ms, session.phase_time()) || !prompted(published_ms, session);
        match session.state {
            State::Idle | State::Starting => open && session.blocking.is_empty(),
            State::Running => open,
            _ => false,
        }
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
        assert!(outlives(&session, 195_000), "the turn ended a moment ago");
        session.prompted_at = Some(100);
        assert!(
            !outlives(&session, 195_000),
            "the main agent asked, and it ended"
        );
        session.prompted_at = None;
        assert!(!Official::Busy.outlives(100_000, 210_000, &session));
        assert!(!Official::Waiting.outlives(0, 210_000, &session), "no time");
        session.state = State::Starting;
        assert!(outlives(&session, 210_000), "compacted while idle");
        session.blocking = "permission".into();
        assert!(!outlives(&session, 210_000), "the log has the prompt");
        session.blocking.clear();
        session.state = State::Ended;
        assert!(!outlives(&session, 210_000));
    }

    #[test]
    fn a_prompt_of_a_background_agent_shows_while_the_main_agent_works() {
        let mut session = Session::default();
        session.state = State::Running;
        session.phase_at = Some(200);
        let outlives = |session: &Session, read| Official::Waiting.outlives(100_400, read, session);
        assert!(
            outlives(&session, 195_000),
            "each hook of the main agent is later"
        );
        session.blocking = "permission".into();
        assert!(
            outlives(&session, 195_000),
            "the reminder names the same prompt"
        );
        // The main agent asked at 100, and the person answered.
        session.prompted_at = Some(100);
        assert!(!outlives(&session, 195_000), "an old read");
        assert!(outlives(&session, 210_000), "a new read still shows one");
        session.prompted_at = Some(90);
        assert!(outlives(&session, 195_000), "an earlier question");
        assert!(!Official::Busy.outlives(100_400, 210_000, &session));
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
