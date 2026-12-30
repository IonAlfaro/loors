//! The Workflow Designer: turns a description into a workflow and checks it before proposing it.

mod architect_tools;
mod proposal_checks;
#[cfg(test)]
mod tests;
mod types;
pub use self::architect_tools::*;
use self::proposal_checks::*;
pub use self::types::*;
