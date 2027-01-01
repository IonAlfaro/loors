//! The Workflow Designer: turns a description into a workflow and checks it before proposing it.

mod architect_tools;
mod miniapp;
mod proposal_checks;
#[cfg(test)]
mod tests;
mod types;
pub use self::architect_tools::*;
pub(crate) use self::miniapp::generate_miniapp_design;
pub use self::types::*;
