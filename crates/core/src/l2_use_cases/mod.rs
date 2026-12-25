//! What the console does, step by step. The steps reach agents, terminals and machines
//! only through the gateways in `boundaries`.
pub mod answer_question;
pub mod boundaries;
pub mod open_terminal;
pub mod read_screen;
pub mod requests;
pub mod send_message;

#[cfg(test)]
mod stand_ins;
