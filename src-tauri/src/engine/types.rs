//! The types of a workflow and of its execution.

mod context;
mod graph;
mod node_kind;
pub use self::graph::*;
pub use self::node_kind::{MainOutput, NodeKind};
