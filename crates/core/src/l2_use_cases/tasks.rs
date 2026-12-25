//! The messages between agents that nobody forgot yet. They live in memory only, so a restart
//! forgets them.
use crate::l1_entities::{envelope::TaskId, task::Task};

#[derive(Default)]
pub struct Tasks;

impl Tasks {
    /// Every task of one receiver, the newest first. It does not look at the terminal.
    pub fn of(&self, _host: &str, _session: &str) -> Vec<Task> {
        todo!()
    }
    /// The host and the session of every message that waits for the user, once per message.
    pub fn held(&self) -> Vec<(String, String)> {
        todo!()
    }
    pub fn find(&self, _host: &str, _session: &str, _id: &TaskId) -> Option<Task> {
        todo!()
    }
}
