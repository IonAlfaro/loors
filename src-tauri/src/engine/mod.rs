//! The workflow engine: the executor and what its nodes are built from.

pub mod approval_links;
pub mod artifacts;
pub(crate) mod command_template;
pub(crate) mod conditions;
mod control_flow_nodes;
pub mod data_rules;
mod delivery;
mod document_nodes;
pub mod effects;
pub mod eval;
pub mod executor;
pub mod gate_audit;
pub mod gate_channels;
pub mod gate_form;
pub mod gate_sla;
pub mod ingest;
pub mod kernel;
pub mod pyenv;
pub mod research_store;
pub mod resume;
pub mod simulate;
pub(crate) mod subflows;
pub mod suite;
pub mod swarm;
pub mod types;
pub mod verifier;
pub mod workflow_contract;

pub use executor::{capture_git_diff, EngineManager};
pub use types::{HumanDecision, WorkflowGraph};
