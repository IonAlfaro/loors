//! The `database` node.

use super::helpers::db_param;
use super::node_config::effective_workspace;
use super::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, WorkflowGraph};
use crate::secrets::expand_env_vars;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub(super) async fn run_database_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let workspace = effective_workspace(graph, node_map, node, ctx);
    let started = std::time::Instant::now();
    let request = db_request(node, ctx, &workspace);
    let answer = match request {
        Ok(request) => crate::db::execute(request).await,
        Err(err) => Err(err),
    };
    match answer {
        Ok(result) => {
            ctx.last.db.row_count = result.rows.len();
            ctx.last.db.result = result.to_json();
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Database ({}): {} row(s){}{} in {} ms.",
                    node.text("engine", "sqlite"),
                    result.rows.len(),
                    result
                        .affected_rows
                        .map(|n| format!(", {n} affected"))
                        .unwrap_or_default(),
                    if result.truncated { " (truncated)" } else { "" },
                    started.elapsed().as_millis()
                ),
            );
            NodeStepOutcome::Continue("ok".to_string())
        }
        Err(err) => {
            ctx.last.db.row_count = 0;
            ctx.last.db.result = serde_json::json!({ "error": err }).to_string();
            log(iter, LogStreamKind::Stderr, format!("Database: {err}"));
            NodeStepOutcome::Continue("error".to_string())
        }
    }
}

/// The query a node describes, with its parameters filled in.
fn db_request(
    node: &GraphNode,
    ctx: &ExecutionContext,
    workspace: &str,
) -> Result<crate::db::DbRequest, String> {
    let engine = crate::db::Engine::parse(&node.text("engine", "sqlite"))?;
    let query = node.text("query", "");
    if crate::db::query_has_template(&query) {
        return Err(
            "The query does not accept {{variables}}: use parameters (?) and paramsTemplate."
                .into(),
        );
    }
    let is_file = engine == crate::db::Engine::Sqlite;
    Ok(crate::db::DbRequest {
        engine,
        // Only ${ENV} is expanded: the URL (and its password) never goes through templates.
        url: if is_file {
            String::new()
        } else {
            expand_env_vars(&node.text("connectionUrl", ""))
                .trim()
                .to_string()
        },
        path: if is_file {
            let path = node.optional("path");
            let path = path.as_deref().unwrap_or(".loors/db/loors.sqlite");
            crate::tools::resolve_safe_path(workspace, path)?
        } else {
            std::path::PathBuf::new()
        },
        write: node.text("mode", "read").eq_ignore_ascii_case("write"),
        create_if_missing: node.flag("createIfMissing", false),
        schema_sql: node.text("schemaSql", ""),
        query,
        params: db_params(node, ctx)?,
        max_rows: node.number("maxRows", 200) as usize,
        timeout: Duration::from_secs(node.number("timeoutSeconds", 30).clamp(1, 600)),
    })
}

/// The parameters of the query. The list is parsed first and each text filled in on its own, so a
/// value can never change the JSON structure or reach the SQL text.
fn db_params(node: &GraphNode, ctx: &ExecutionContext) -> Result<Vec<Value>, String> {
    let parsed: Value = serde_json::from_str(node.text("paramsTemplate", "[]").trim())
        .map_err(|e| format!("paramsTemplate is not a valid JSON array: {e}"))?;
    let Value::Array(items) = parsed else {
        return Err("paramsTemplate must be a JSON array, e.g. [\"{{agent_output}}\", 5]".into());
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, value)| db_param(ctx, i, value))
        .collect()
}
