//! Shared research state for a run (or a longer campaign).
//!
//! A run's `ExecutionContext` is plain text passed from node to node, and each parallel branch
//! gets a context of its own. Research needs memory that every node and branch can read and
//! write, that survives a restart and that a person can open and read. This is it: an
//! append-only log of events (`events.jsonl`) under `<workspace>/.loors/research/<campaign>/`,
//! folded into entries when read.
//!
//! * An entry is identified by its kind and key (`claim` + `c1`). Writing the same key again
//!   updates only the fields that changed; writing nothing new appends nothing, so a node that
//!   a restarted run repeats does not duplicate anything.
//! * The folder is outside any git worktree a branch uses, so branches share one store.
//! * A line cut short by a crash is skipped on read instead of failing the run.
//!
//! Limits: writers in one process are serialised by a lock; two Loors processes writing to the
//! same campaign at once are not (each event is one `write`, so lines do not interleave, but
//! two writers can both decide an entry is new).

#[allow(unused_imports)]
use serde::{Deserialize, Serialize};
#[allow(unused_imports)]
use serde_json::{json, Map, Value};
#[allow(unused_imports)]
use std::collections::BTreeMap;
#[allow(unused_imports)]
use std::future::Future;
#[allow(unused_imports)]
use std::io::Write;
#[allow(unused_imports)]
use std::path::PathBuf;
#[allow(unused_imports)]
use std::sync::{Arc, Mutex};
#[allow(unused_imports)]
use std::time::{SystemTime, UNIX_EPOCH};

mod digest;
mod events;
#[cfg(test)]
mod report_tests;
#[cfg(test)]
mod stagnation_tests;
#[cfg(test)]
mod tests;
#[allow(unused_imports)]
pub use self::digest::*;
#[allow(unused_imports)]
pub use self::events::*;
