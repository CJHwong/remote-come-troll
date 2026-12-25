//! Every action on a terminal starts here: the session is live, and it is still where
//! the page saw it.
use super::boundaries::{AgentGateway, Session, SessionGateway, TerminalGateway};
use crate::l1_entities::failure::{Failure, Kind};

/// The terminal of a session, held until this value is dropped.
pub struct OpenTerminal<Gateways: TerminalGateway> {
    pub terminal: Gateways::Terminal,
    _guard: Gateways::Guard,
}

/// Find a session whose host answers. A cached row cannot authorize a terminal action.
pub(super) async fn live_session<Gateways: SessionGateway>(
    gateways: &Gateways,
    id: &str,
    host: Option<&str>,
) -> Result<Session<Gateways::Row>, Failure> {
    online(gateways.find(id, host).await?)
}

pub(super) fn online<Row>(session: Session<Row>) -> Result<Session<Row>, Failure> {
    if session.offline {
        return Err(Failure::new(
            Kind::Conflict,
            "offline",
            "This session's host is offline. Live terminal actions are disabled.",
        ));
    }
    Ok(session)
}

pub(super) fn still_there<Row>(
    session: &Session<Row>,
    host: Option<&str>,
    pane: Option<&str>,
) -> Result<(), Failure> {
    if host.is_some_and(|host| host != session.host) {
        return Err(Failure::stale(
            "The selected session moved to another host.",
        ));
    }
    if pane.is_some_and(|pane| pane != session.pane) {
        return Err(Failure::stale(
            "The selected session moved to another pane.",
        ));
    }
    Ok(())
}

/// An unknown agent gets no keys, because nobody knows what they do.
pub(super) fn known_agent<Row>(
    session: &Session<Row>,
) -> Result<&'static dyn AgentGateway, Failure> {
    session.agent.ok_or_else(|| {
        Failure::new(
            Kind::Conflict,
            "unknown_agent",
            "This version does not support the agent of this session.",
        )
    })
}

/// Hold the terminal of a session, and prove that its agent still owns it. `expected` is
/// the host and the pane the page shows.
pub async fn open_terminal<Gateways: TerminalGateway>(
    gateways: &Gateways,
    id: &str,
    expected: Option<(&str, &str)>,
) -> Result<OpenTerminal<Gateways>, Failure> {
    let session = live_session(gateways, id, expected.map(|(host, _)| host)).await?;
    if expected.is_some_and(|(host, pane)| host != session.host || pane != session.pane) {
        return Err(Failure::stale(
            "The selected terminal changed. Reopen Terminal.",
        ));
    }
    let guard = gateways.lock(&session).await;
    let terminal = gateways.terminal(&session)?;
    gateways.verify_owner(&terminal).await?;
    Ok(OpenTerminal {
        terminal,
        _guard: guard,
    })
}
