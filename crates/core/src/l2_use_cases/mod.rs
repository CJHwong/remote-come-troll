//! What the console does, step by step. The steps reach agents, terminals and machines
//! only through the gateways in `boundaries`.
pub mod answer_question;
pub mod ask_agent;
pub mod boundaries;
pub mod list_agents;
pub mod open_terminal;
pub mod read_screen;
pub mod read_task;
pub mod requests;
pub mod send_message;
pub mod tasks;

#[cfg(test)]
mod stand_ins;
