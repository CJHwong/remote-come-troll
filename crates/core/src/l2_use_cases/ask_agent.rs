//! One agent sends a message to another one: check both sides, then deliver it, or hold it for
//! the user.
use super::{
    boundaries::{ClockGateway, ConversationGateway, TerminalGateway},
    tasks::Tasks,
};
use crate::l1_entities::{envelope::TaskId, failure::Failure, safety::Safety, task::Task};

/// A session on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address<'a> {
    pub host: &'a str,
    pub session: &'a str,
}

pub struct Ask<'a> {
    pub from: Address<'a>,
    pub to: Address<'a>,
    pub text: &'a str,
    /// Chosen by the sender. A repeat gets the first task, and nothing is sent again.
    pub request: &'a str,
    /// Any number that is hard to guess. It becomes the mark in the text.
    pub number: u32,
}

/// A refusal before the text reaches the pane is an error and leaves no task. After that,
/// the result is always a task, which can be `Failed`.
pub async fn ask_agent<Gateways, Conversations>(
    _gateways: &Gateways,
    _conversations: &Conversations,
    _safety: &Safety<'_>,
    _tasks: &Tasks,
    _ask: Ask<'_>,
) -> Result<Task, Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    todo!()
}

/// The user lets a held message go. It passes every check of a new message except the one on
/// the rights. If a check fails, the message stays held.
pub async fn release_task<Gateways, Conversations>(
    _gateways: &Gateways,
    _conversations: &Conversations,
    _safety: &Safety<'_>,
    _tasks: &Tasks,
    _to: Address<'_>,
    _id: &TaskId,
) -> Result<Task, Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    todo!()
}

/// The user throws a held message away.
pub fn drop_task<Gateways: ClockGateway>(
    _gateways: &Gateways,
    _tasks: &Tasks,
    _to: Address<'_>,
    _id: &TaskId,
) -> Result<Task, Failure> {
    todo!()
}
