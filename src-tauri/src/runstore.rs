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

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

mod gates;
mod maintenance;
mod queries;
mod schema;
#[cfg(test)]
mod tests;
mod trigger_events;
mod usage;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::maintenance::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::queries::*;
pub use self::schema::*;
