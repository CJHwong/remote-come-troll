//! What became of a message to an agent. There is no worker in the background: the answer is
//! worked out from the transcript and the client when somebody asks.
use super::{
    ask_agent::Address,
    boundaries::{ClockGateway, ConversationGateway, SessionGateway},
    tasks::Tasks,
};
use crate::l1_entities::{envelope::TaskId, failure::Failure, task::Task};

pub async fn read_task<Gateways, Conversations>(
    _gateways: &Gateways,
    _conversations: &Conversations,
    _tasks: &Tasks,
    _to: Address<'_>,
    _id: &TaskId,
) -> Result<Task, Failure>
where
    Gateways: SessionGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    todo!()
}
