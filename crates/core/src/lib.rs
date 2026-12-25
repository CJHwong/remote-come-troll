//! The rules of the console, without any agent, terminal or web code.
//!
//! Dependencies point inward only: the server knows this crate, and this crate knows
//! nothing about the server. Cargo refuses the opposite direction as a cycle.
pub mod l1_entities;
pub mod l2_use_cases;

#[cfg(test)]
mod layers;
