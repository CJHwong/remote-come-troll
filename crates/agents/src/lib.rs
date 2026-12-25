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

use question::Dialog;
use serde_json::Value;
use timeline::Timeline;

pub trait Agent: Send + Sync {
    /// The name in hook events and in every session row.
    fn runtime(&self) -> &'static str;
    /// Its command on the search path.
    fn program(&self) -> &'static str {
        self.runtime()
    }
    /// Whether `command`, as `ps` prints it, is this agent.
    fn runs_as(&self, command: &str) -> bool;
    /// Whether a transcript record is a turn or a tool call. A title or a snapshot is not.
    fn is_activity(&self, record: &Value) -> bool;
    /// Add one transcript record to the timeline. One record can hold several messages.
    /// Stop before the message number `stop`, which a page before it already shows.
    fn record(&self, timeline: &mut Timeline, record: &Value, stop: i64);
    /// The question the client shows now, read from the visible pane.
    fn dialog(&self, screen: &str) -> Option<Dialog>;
    fn answering(&self) -> Answering;
    /// Why this message must not go to the client, if there is a reason.
    fn refuses(&self, text: &str) -> Option<Refusal>;
    /// The same for text that arrives as one paste beside a message.
    fn refuses_paste(&self, text: &str) -> Option<Refusal>;
    fn readiness(&self) -> Readiness;
}

/// How a client takes an answer that is not in the list, and how a set of answers ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answering {
    /// A digit opens a row to type in. The client shows a set once more before it takes it.
    OwnRow,
    /// Tab opens a note on the last row, and the text must be a marked paste.
    Note,
}

/// What shows that a client is free for a message.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The client reports what it waits for.
    LiveStatus,
    /// Only the events tell, and they must belong to the thread in this pane.
    ConfirmedThread,
}

#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
}
impl PartialEq for dyn Agent {
    fn eq(&self, other: &Self) -> bool {
        self.runtime() == other.runtime()
    }
}
impl Eq for dyn Agent {}

fn file_name(command: &str) -> &str {
    std::path::Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
}

/// For code that finds the sessions of one agent in its own way.
pub static CLAUDE: &dyn Agent = &claude::Claude;
pub static CODEX: &dyn Agent = &codex::Codex;

static AGENTS: [&dyn Agent; 2] = [&claude::Claude, &codex::Codex];

pub fn all() -> impl Iterator<Item = &'static dyn Agent> {
    AGENTS.into_iter()
}

pub fn find(runtime: &str) -> Option<&'static dyn Agent> {
    AGENTS.into_iter().find(|agent| agent.runtime() == runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_agent_knows_only_its_own_process() {
        let [claude, codex] = ["claude", "codex"].map(|name| find(name).unwrap());
        for command in [
            "claude",
            "/opt/Claude",
            "/home/a/.local/share/claude/versions/2.1.0",
            "/usr/lib/node_modules/claude-code/cli",
        ] {
            assert!(
                claude.runs_as(command) && !codex.runs_as(command),
                "{command}"
            );
        }
        assert!(codex.runs_as("/opt/bin/codex") && !claude.runs_as("/opt/bin/codex"));
        assert!(!codex.runs_as("/opt/bin/Codex") && !codex.runs_as("codex-helper"));
    }

    #[test]
    fn an_unknown_agent_is_never_read_as_another_one() {
        assert_eq!(find("claude").map(|agent| agent.runtime()), Some("claude"));
        assert_eq!(find("codex").map(|agent| agent.runtime()), Some("codex"));
        for name in ["pi", "Claude", ""] {
            assert!(find(name).is_none(), "{name:?} was taken for a known agent");
        }
    }
}
