//! Persistent run history.
//!
//! Every engine event of every run (desktop, `serve`, `up`/`daemon` services) is mirrored
//! into a SQLite database at `<data-dir>/loors.db`. Writes happen on a dedicated thread, so
//! the engine never waits on the disk; if the queue overflows the event is dropped and
//! counted instead of blocking the run.
//!
//! The history is the foundation for the control tower (list/inspect past runs), replay and
//! cost reporting. It is deliberately append-only and schema-versioned (`PRAGMA user_version`).
//!
//! Environment:
//! - `LOORS_RUN_STORE=off` disables the store entirely.
//! - `LOORS_RUN_RETENTION_DAYS` (default 30, `0` keeps everything) prunes old runs at startup.

#[allow(unused_imports)]
use crate::engine::types::{EngineEvent, RunCheckpoint};
#[allow(unused_imports)]
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
#[allow(unused_imports)]
use serde::Serialize;
#[allow(unused_imports)]
use serde_json::{json, Value};
#[allow(unused_imports)]
use std::collections::HashMap;
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[allow(unused_imports)]
use std::sync::atomic::{AtomicU64, Ordering};
#[allow(unused_imports)]
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
#[cfg(not(test))]
#[allow(unused_imports)]
use std::sync::OnceLock;
#[allow(unused_imports)]
use std::sync::{Arc, Mutex};
#[allow(unused_imports)]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod gates;
mod maintenance;
mod queries;
mod schema;
#[cfg(test)]
mod tests;
mod trigger_events;
mod usage;
#[allow(unused_imports)]
pub use self::maintenance::*;
#[allow(unused_imports)]
pub use self::queries::*;
#[allow(unused_imports)]
pub use self::schema::*;
