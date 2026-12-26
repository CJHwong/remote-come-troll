//! A message from one agent to another, and what became of it.
use super::{envelope::TaskId, failure::Failure, rights::Rights, turns::Reply};
use std::time::Instant;

/// A session on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address<'a> {
    pub host: &'a str,
    pub session: &'a str,
}

/// One side of a task, as it was when the message came in.
#[derive(Debug, Clone, PartialEq)]
pub struct Party {
    pub host: String,
    pub session: String,
    pub title: String,
    pub agent: String,
    pub rights: Rights,
}
impl Party {
    pub fn address(&self) -> Address<'_> {
        Address {
            host: &self.host,
            session: &self.session,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Queued(Instant),
    Canceled,
    /// It waits until the user releases or drops it. The words say why.
    Held(&'static str),
    /// It is in the pane, and the transcript does not show it yet.
    Sent,
    /// The receiver took it. It may have said something, but its work goes on.
    Working(Option<Reply>),
    /// The receiver waits for its user.
    Waiting(Option<Reply>),
    Done(Reply),
    Failed(Failure),
    /// The user did not let it go.
    Rejected(Failure),
}
impl State {
    /// The receiver has the message, and it said nothing yet.
    pub fn owes_an_answer(&self) -> bool {
        matches!(self, Self::Sent | Self::Working(None) | Self::Waiting(None))
    }
    /// Nothing changes any more.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Canceled | Self::Done(_) | Self::Failed(_) | Self::Rejected(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: TaskId,
    pub from: Party,
    pub to: Party,
    pub step: u8,
    /// The text of the sender, without the first line.
    pub text: String,
    pub state: State,
    /// Another message went into the same turn, so the reply may answer that one too.
    pub mixed: bool,
    pub made: Instant,
    /// The last change of the state.
    pub changed: Instant,
}
