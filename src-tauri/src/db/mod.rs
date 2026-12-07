//! Database access for the `database` workflow node.
//!
//! Phase 1 supports SQLite (bundled, no external client needed). Safety rules are
//! enforced by the database engine itself, not by inspecting the SQL text:
//! read-only connections, an authorizer that denies ATTACH/PRAGMA/extensions,
//! bound parameters, a single statement, and row/byte/time limits.

pub use policy::Engine;
#[allow(unused_imports)]
use serde_json::{json, Map, Value};
#[allow(unused_imports)]
use std::path::PathBuf;
#[allow(unused_imports)]
use std::time::Duration;

mod execute;
mod mssql;
mod mysql;
mod oracle;
mod policy;
mod postgres;
mod request;
#[allow(unused_imports)]
pub use self::execute::*;
#[allow(unused_imports)]
pub use self::request::*;
