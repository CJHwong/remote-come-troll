//! What the use cases need from outside. Each gateway holds only what a use case calls.
mod agent;
mod clock;
mod conversation;
mod question;
mod session;
mod task;
mod terminal;

pub use agent::{AgentGateway, Answering, Readiness};
pub use clock::ClockGateway;
pub use conversation::{ConversationGateway, Seen, Standing};
pub use question::QuestionGateway;
pub use session::{Activity, Session, SessionGateway};
pub use task::{OpenTask, TaskGateway};
pub use terminal::{Look, TerminalGateway};
