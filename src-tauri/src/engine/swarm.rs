//! A team of agents that share a board and split a task.

use super::executor::reserve_run_llm_call;
use crate::engine::executor::EventEmitter;
#[cfg(test)]
use crate::hardware::RuntimeBackendKind;
use crate::inference::parse_inline_tool_calls;
pub use node::{run_swarm_node, SwarmRequest};
use turn::{run_single_swarm_agent_turn, TurnSpec};

mod config;
mod node;
#[cfg(test)]
mod tests;
mod turn;
mod types;
pub use self::config::*;
pub use self::types::*;
