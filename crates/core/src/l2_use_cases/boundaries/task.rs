use crate::l1_entities::task::Task;

/// A message that did not end yet, with what the server needs to go on with it.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenTask {
    /// It is `Queued`, `Held` or `Sent`. The transcript of the receiver tells the rest.
    pub task: Task,
    pub request: String,
    /// The pane of the receiver.
    pub pane: String,
}

/// Where the open messages outlive the server.
pub trait TaskGateway: Send + Sync {
    /// Replace what was there before. A message that is not in `open` must never come back,
    /// because it could arrive twice.
    fn save(&self, open: &[OpenTask]);
}
