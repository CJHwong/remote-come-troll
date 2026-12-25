//! What the use cases need from outside. Each gateway holds only what a use case calls.
mod agent;
mod clock;
mod question;
mod session;
mod terminal;

pub use agent::{AgentGateway, Answering, Readiness};
pub use clock::ClockGateway;
pub use question::QuestionGateway;
pub use session::{Session, SessionGateway};
pub use terminal::TerminalGateway;
