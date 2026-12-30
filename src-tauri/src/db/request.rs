//! What the database node asks for, what it gets back and the limits of both.

use super::policy::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

pub const MAX_ROWS_HARD: usize = 10_000;
pub const MAX_QUERY_BYTES: usize = 64 * 1024;
pub(super) const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct DbRequest {
    pub engine: Engine,
    /// Connection URL for PostgreSQL / MySQL / Oracle / SQL Server (already `${ENV}`-expanded). Never logged.
    pub url: String,
    /// SQLite only: absolute path already resolved inside the workspace by the caller.
    pub path: PathBuf,
    pub write: bool,
    pub create_if_missing: bool,
    /// Run once, only when the database file is created by this call.
    pub schema_sql: String,
    pub query: String,
    pub params: Vec<Value>,
    pub max_rows: usize,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct DbResult {
    pub columns: Vec<String>,
    pub rows: Vec<Value>,
    pub truncated: bool,
    pub affected_rows: Option<usize>,
}

impl DbResult {
    pub fn to_json(&self) -> String {
        json!({
            "columns": self.columns,
            "rows": self.rows,
            "rowCount": self.rows.len(),
            "truncated": self.truncated,
            "affectedRows": self.affected_rows,
        })
        .to_string()
    }
}

/// Every column needs a name of its own: rows are objects, so of two called `id` one would be lost.
pub(super) fn unique_columns(names: Vec<String>) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    let taken: std::collections::HashSet<String> = names.iter().cloned().collect();
    names
        .into_iter()
        .map(|name| {
            let mut unique = name.clone();
            let mut n = 1;
            while used.contains(&unique) || (n > 1 && taken.contains(&unique)) {
                n += 1;
                unique = format!("{name}_{n}");
            }
            used.insert(unique.clone());
            unique
        })
        .collect()
}

/// SQL must stay static: values go through `params`, never through `{{templates}}`.
pub fn query_has_template(query: &str) -> bool {
    query.contains("{{")
}
