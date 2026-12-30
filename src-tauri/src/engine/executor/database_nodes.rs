//! The `database` node.

use super::*;

pub(super) async fn run_database_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    match node.data.kind.as_str() {
        "database" => {
            let iter = ctx.iteration;
            let workspace = effective_workspace(graph, node_map, node, ctx);
            let started = std::time::Instant::now();
            let db_res: Result<crate::db::DbResult, String> = async {
                let engine = crate::db::Engine::parse(&config_str(node, "engine", "sqlite"))?;
                let query = config_str(node, "query", "");
                if crate::db::query_has_template(&query) {
                    return Err("The query does not accept {{variables}}: use parameters (?) and paramsTemplate.".into());
                }
                // Parse the parameter list first, then render each string on its own so
                // a value can never change the JSON structure or reach the SQL text.
                let raw_params = config_str(node, "paramsTemplate", "[]");
                let parsed: Value = serde_json::from_str(raw_params.trim())
                    .map_err(|e| format!("paramsTemplate is not a valid JSON array: {e}"))?;
                let Value::Array(items) = parsed else {
                    return Err("paramsTemplate must be a JSON array, e.g. [\"{{agent_output}}\", 5]".into());
                };
                let params: Vec<Value> = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| db_param(ctx, i, v))
                    .collect::<Result<_, _>>()?;
                let (path, url) = if engine == crate::db::Engine::Sqlite {
                    let rel = Some(config_str(node, "path", ""))
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| ".loors/db/loors.sqlite".to_string());
                    (crate::tools::resolve_safe_path(&workspace, &rel)?, String::new())
                } else {
                    // Only ${ENV} is expanded: the URL (and its password) never goes through templates.
                    (
                        std::path::PathBuf::new(),
                        expand_env_vars(&config_str(node, "connectionUrl", "")).trim().to_string(),
                    )
                };
                let write = config_str(node, "mode", "read").eq_ignore_ascii_case("write");
                crate::db::execute(crate::db::DbRequest {
                    engine,
                    url,
                    path,
                    write,
                    create_if_missing: node
                        .data
                        .config
                        .get("createIfMissing")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    schema_sql: config_str(node, "schemaSql", ""),
                    query,
                    params,
                    max_rows: config_u64(node, "maxRows", 200) as usize,
                    timeout: Duration::from_secs(config_u64(node, "timeoutSeconds", 30).clamp(1, 600)),
                })
                .await
            }
            .await;
            match db_res {
                Ok(result) => {
                    ctx.last_db_row_count = result.rows.len();
                    ctx.last_db_result = result.to_json();
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Database ({}): {} row(s){}{} in {} ms.",
                            config_str(node, "engine", "sqlite"),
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
                    ctx.last_db_row_count = 0;
                    ctx.last_db_result = serde_json::json!({ "error": err }).to_string();
                    log(iter, LogStreamKind::Stderr, format!("Database: {err}"));
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
        }
        _ => NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Invalid database node dispatch".into(),
        ),
    }
}
