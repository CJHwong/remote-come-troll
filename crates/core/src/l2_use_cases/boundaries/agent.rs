use crate::l1_entities::{dialog::Dialog, failure::Failure};

/// How one coding agent takes messages and answers.
pub trait AgentGateway: Send + Sync {
    /// Its name in text for the user.
    fn name(&self) -> &'static str;
    /// The question the client shows now, read from the visible pane.
    fn dialog(&self, screen: &str) -> Option<Dialog>;
    fn answering(&self) -> Answering;
    /// Why this message must not go to the client, if there is a reason.
    fn refuses(&self, text: &str) -> Option<Failure>;
    /// The same for text that arrives as one paste beside a message.
    fn refuses_paste(&self, text: &str) -> Option<Failure>;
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
