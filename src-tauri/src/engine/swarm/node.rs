//! Swarm node driver: rounds of a coordinator turn followed by the workers it woke up.

#[allow(unused_imports)]
use super::{
    compute_hardware_concurrency, create_worker_checkout, integrate_worker_checkout, run_git_cmd,
    run_single_swarm_agent_turn, unfit_claimed_files, EventEmitter, FileFormat, SwarmBoard,
    SwarmConfig, SwarmModelDefaults, SwarmRunResult, SwarmWorkerSpec,
};
#[allow(unused_imports)]
use crate::engine::executor::{LLM_BUDGET_EXHAUSTED, RUN_LLM_BUDGET};
#[allow(unused_imports)]
use crate::engine::research_store;
#[allow(unused_imports)]
use crate::engine::types::{EngineEvent, LogStreamKind};
#[allow(unused_imports)]
use crate::hardware::{detect_hardware_profile, RuntimeBackendKind};
#[allow(unused_imports)]
use crate::inference::llama_cpp::LlamaCppManager;
#[allow(unused_imports)]
use std::collections::{HashMap, HashSet};
#[allow(unused_imports)]
use std::path::PathBuf;
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, Ordering};
#[allow(unused_imports)]
use std::sync::{Arc, Mutex};
#[allow(unused_imports)]
use tokio::sync::Semaphore;
#[allow(unused_imports)]
use tokio::task::JoinSet;

mod run;
mod workers;
#[allow(unused_imports)]
pub use self::run::*;
#[allow(unused_imports)]
pub use self::workers::*;
