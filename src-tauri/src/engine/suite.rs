//! Test suites for workflows: `loors-cli test suite.json`.
//!
//! A suite names a workflow and lists cases. Each case runs the workflow with every
//! effectful node answered by a fixture (see `engine::effects`), so it costs nothing, touches
//! nothing and gives the same answer every time, and then checks what happened.
//!
//! ```json
//! { "name": "Invoices", "workflow": "invoices.loors.json",
//!   "cases": [{
//!     "name": "rejects a bad IBAN",
//!     "prompt": "invoice 42",
//!     "mocks": { "extract": {"output": "{\"iban\":\"ES00\"}"}, "ask": {"approved": false} },
//!     "expect": { "outcome": "completed", "visited": ["validate"], "notVisited": ["write_erp"],
//!                 "effects": { "notCalled": ["write_erp"] },
//!                 "nodes": { "validate": { "contains": "iban" } } } }] }
//! ```
//!
//! `mode` is `mock` (default), `dryrun` or `record`; `cassette` names a file of fixtures (read
//! in `mock`, written in `record`) and its fixtures are overridden by the case's own `mocks`.
//! Paths are relative to the suite file.

#[allow(unused_imports)]
use super::effects::{Call, EffectPolicy, Mode};
#[allow(unused_imports)]
use super::executor::{execute_graph, EventEmitter, GateSlot};
#[allow(unused_imports)]
use super::types::{EngineEvent, NodeStatusKind, RunOutcomeKind, WorkflowGraph};
#[allow(unused_imports)]
use crate::hardware::RuntimeBackendKind;
#[allow(unused_imports)]
use crate::inference::llama_cpp::LlamaCppManager;
#[allow(unused_imports)]
use serde::Deserialize;
#[allow(unused_imports)]
use serde_json::{Map, Value};
#[allow(unused_imports)]
use std::collections::{BTreeSet, HashMap};
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, Ordering};
#[allow(unused_imports)]
use std::sync::{Arc, Mutex};
#[allow(unused_imports)]
use std::time::{Duration, Instant};

mod model;
mod report;
#[allow(unused_imports)]
pub use self::model::*;
#[allow(unused_imports)]
pub use self::report::*;
