//! Database access for the `database` workflow node.
//!
//! Phase 1 supports SQLite (bundled, no external client needed). Safety rules are
//! enforced by the database engine itself, not by inspecting the SQL text:
//! read-only connections, an authorizer that denies ATTACH/PRAGMA/extensions,
//! bound parameters, a single statement, and row/byte/time limits.

pub use policy::Engine;

mod execute;
mod mssql;
mod mysql;
mod oracle;
mod policy;
mod postgres;
mod request;
pub use self::execute::*;
pub use self::request::*;
