//! What each coding agent does in its own way. One file per agent.
//!
//! To add an agent, write its file and name it in `AGENTS`. That alone lists no session.
//! The agent also needs:
//! - a way to find its sessions, in the `discovery` module of the server,
//! - the layout of its transcripts, in `profile_metadata` of the hooks,
//! - a check that its client is ready for a message, in the `terminal` module of the server,
//! - a name and a logo in the page, in `app.js`.
//!
//! No other code may guess an agent: `find` returns nothing for a name it does not know.
mod claude;
mod codex;
pub mod question;
pub mod timeline;
mod tools;

use serde_json::Value;
use timeline::Timeline;

pub trait Agent: Send + Sync {
    /// The name in hook events and in every session row.
    fn runtime(&self) -> &'static str;
    /// Add one transcript record to the timeline. One record can hold several messages.
    /// Stop before the message number `stop`, which a page before it already shows.
    fn record(&self, timeline: &mut Timeline, record: &Value, stop: i64);
}
impl PartialEq for dyn Agent {
    fn eq(&self, other: &Self) -> bool {
        self.runtime() == other.runtime()
    }
}
impl Eq for dyn Agent {}

static AGENTS: [&dyn Agent; 2] = [&claude::Claude, &codex::Codex];

pub fn find(runtime: &str) -> Option<&'static dyn Agent> {
    AGENTS.into_iter().find(|agent| agent.runtime() == runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_agent_is_never_read_as_another_one() {
        assert_eq!(find("claude").map(|agent| agent.runtime()), Some("claude"));
        assert_eq!(find("codex").map(|agent| agent.runtime()), Some("codex"));
        for name in ["pi", "Claude", ""] {
            assert!(find(name).is_none(), "{name:?} was taken for a known agent");
        }
    }
}
