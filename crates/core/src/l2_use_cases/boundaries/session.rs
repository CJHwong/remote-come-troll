use super::AgentGateway;
use crate::l1_entities::failure::Failure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Free for a message. Its background work may still run.
    Idle,
    Busy,
    /// It waits for its user.
    Waiting,
    Unknown,
}

/// A session as the rules see it. `row` is what the gateway knows about it, and no rule
/// reads it.
pub struct Session<Row> {
    pub id: String,
    pub title: String,
    /// The folder the agent works in.
    pub folder: String,
    pub activity: Activity,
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
    /// Look at this one machine now. The row that `find` returns can be some seconds old.
    /// Nothing means that the look worked and the session is not there. After an error,
    /// nobody knows.
    fn find_now(
        &self,
        id: &str,
        host: &str,
    ) -> impl Future<Output = Result<Option<Session<Self::Row>>, Failure>> + Send;
    /// Every session in a terminal, on every machine.
    fn list(&self) -> impl Future<Output = Vec<Session<Self::Row>>> + Send;
    /// Whether the events of this session belong to the thread in its pane now.
    fn confirms_thread(&self, session: &Session<Self::Row>) -> impl Future<Output = bool> + Send;
    /// The dialog the client reports as open, or an error when it does not answer.
    fn open_dialog(
        &self,
        session: &Session<Self::Row>,
    ) -> impl Future<Output = Result<Option<String>, String>> + Send;
}
