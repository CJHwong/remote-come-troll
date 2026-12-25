//! The sessions that an agent can ask.
use super::boundaries::{Session, SessionGateway};

pub async fn list_agents<Gateways: SessionGateway>(
    gateways: &Gateways,
) -> Vec<Session<Gateways::Row>> {
    let mut sessions = gateways.list().await;
    sessions.retain(|session| session.agent.is_some());
    sessions
}
