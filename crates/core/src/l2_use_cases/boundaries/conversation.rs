use super::Session;
use crate::l1_entities::{envelope::TaskId, failure::Failure, rights::Rights, turns::Course};
use std::time::Duration;

/// What an agent works on now.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    /// The step of the message it works on, or 0 when a person started the turn.
    pub step: u8,
    pub rights: Rights,
}

/// What the transcript shows of one message.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// Nothing when the transcript does not have the message.
    pub course: Option<Course>,
    /// How long the transcript has not grown, as this machine saw it.
    pub quiet: Duration,
}

/// The turns in the transcript of a session, as they are now and never from a cache.
pub trait ConversationGateway<Row>: Sync {
    fn standing(
        &self,
        session: &Session<Row>,
    ) -> impl Future<Output = Result<Standing, Failure>> + Send;
    fn seen(
        &self,
        session: &Session<Row>,
        task: &TaskId,
    ) -> impl Future<Output = Result<Seen, Failure>> + Send;
}
