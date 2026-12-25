use super::AgentGateway;
use crate::l1_entities::failure::Failure;

/// A session as the rules see it. `row` is what the gateway knows about it, and no rule
/// reads it.
pub struct Session<Row> {
    pub host: String,
    pub pane: String,
    /// Cached rows may be shown, but the host did not answer the latest probe.
    pub offline: bool,
    pub needs_input: bool,
    /// Nothing for an agent this version does not know.
    pub agent: Option<&'static dyn AgentGateway>,
    pub row: Row,
}

pub trait SessionGateway: Sync {
    type Row: Send + Sync;
    /// Find the session on the named host. Without a host, a shared id is refused, not
    /// guessed.
    fn find(
        &self,
        id: &str,
        host: Option<&str>,
    ) -> impl Future<Output = Result<Session<Self::Row>, Failure>> + Send;
    /// Whether the events of this session belong to the thread in its pane now.
    fn confirms_thread(&self, session: &Session<Self::Row>) -> impl Future<Output = bool> + Send;
    /// The dialog the client reports as open, or an error when it does not answer.
    fn open_dialog(
        &self,
        session: &Session<Self::Row>,
    ) -> impl Future<Output = Result<Option<String>, String>> + Send;
}
