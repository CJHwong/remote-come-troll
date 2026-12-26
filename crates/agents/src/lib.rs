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
mod commands;
mod pi;
pub mod question;
mod screen;
pub mod timeline;
mod tools;

use rc_troll_core::{l1_entities::rights::Rights, l2_use_cases::boundaries::AgentGateway};
use serde_json::Value;
use timeline::Timeline;

/// An agent as the server sees it. `AgentGateway` holds what sending and answering need.
pub trait Agent: AgentGateway {
    /// The name in hook events and in every session row.
    fn runtime(&self) -> &'static str;
    /// Its command on the search path.
    fn program(&self) -> &'static str {
        self.runtime()
    }
    /// Whether `command`, as `ps` prints it, is this agent.
    fn runs_as(&self, command: &str) -> bool;
    /// Whether a session of this agent can have `id`. An event can carry any text.
    fn takes_id(&self, id: &str) -> bool {
        is_uuid(id)
    }
    /// Whether its process holds one session at a time. A new session then replaces the one
    /// before it, also when the end of that one never arrived.
    fn holds_one_session(&self) -> bool {
        false
    }
    /// The start of the file that the client opens in the editor of the user (Ctrl+G). The name
    /// ends in `.md`.
    fn editor_file(&self) -> &'static str;
    /// Whether `command`, with its arguments, is an editor that holds the message of the user.
    fn is_editor(&self, command: &str) -> bool {
        let file = command.split_once(self.editor_file());
        file.is_some_and(|(_, rest)| rest.contains(".md"))
    }
    /// What the client lets its agent do before a record says it.
    fn first_rights(&self) -> Rights {
        Rights::Unknown
    }
    /// Whether a transcript record is a turn or a tool call. A title or a snapshot is not.
    fn is_activity(&self, record: &Value) -> bool;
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

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

fn file_name(command: &str) -> &str {
    std::path::Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
}

/// For code that finds the sessions of one agent in its own way.
pub static CLAUDE: &dyn Agent = &claude::Claude;
pub static CODEX: &dyn Agent = &codex::Codex;
pub static PI: &dyn Agent = &pi::Pi;

static AGENTS: [&dyn Agent; 3] = [&claude::Claude, &codex::Codex, &pi::Pi];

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
    fn each_agent_knows_the_editor_that_it_opened() {
        let editors = [
            (
                CLAUDE,
                "vim /private/tmp/claude-host-501/claude-prompt-22e8c9dd.md",
            ),
            (
                CODEX,
                "/bin/sh -c nano \"$1\" sh /home/a b/.codex/editor/.tmpsNDO3K.md",
            ),
            (PI, "zed --wait /tmp/pi-editor-lvbGB8/prompt.md"),
        ];
        for (agent, _) in editors {
            for (owner, command) in editors {
                assert_eq!(agent.is_editor(command), agent == owner, "{command}");
            }
            for other in ["vim notes.md", "caffeinate -i -t 300", ""] {
                assert!(!agent.is_editor(other), "{other}");
            }
        }
    }

    #[test]
    fn only_pi_takes_an_id_that_a_person_chose() {
        let [claude, codex, pi] = ["claude", "codex", "pi"].map(|name| find(name).unwrap());
        for (id, everywhere) in [
            ("01a2af18-c098-7375-8e02-0f5ecb52a357", true),
            ("01A2AF18-c098-7375-8e02-0f5ecb52a357", false),
            ("my-task", false),
        ] {
            assert_eq!(claude.takes_id(id), everywhere, "{id}");
            assert_eq!(codex.takes_id(id), everywhere, "{id}");
            assert!(pi.takes_id(id), "{id}");
        }
    }

    #[test]
    fn an_unknown_agent_is_never_read_as_another_one() {
        assert_eq!(find("claude").map(|agent| agent.runtime()), Some("claude"));
        assert_eq!(find("codex").map(|agent| agent.runtime()), Some("codex"));
        for name in ["helper", "Claude", ""] {
            assert!(find(name).is_none(), "{name:?} was taken for a known agent");
        }
    }
}
