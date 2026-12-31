//! What an agent node can call besides the built-in tools: MCP servers, skills and sub-workflows.

use crate::engine::executor::graph_helpers::find_connected_nodes_by_handle;
use crate::engine::executor::node_config::{effective_workspace, mcp_config_from_node};
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::knowledge::{build_knowledge_tree, build_or_update_index, KnowledgeIndex};
use crate::mcp::{mcp_prefixed_tool_name, McpSession};
use crate::runtime::find_installed_binary;
use crate::skills::{load_skill_file, LoadedSkill};
use crate::tool_rules::definition;
use crate::tools::{execute_tool_result_cancellable, tool_definitions, ToolResult, ToolStatus};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Everything an agent node can call besides the built-in workspace tools:
/// on-demand skills, the RAG index and the connected MCP servers.
pub(super) struct AgentToolbox {
    pub(super) on_demand_skills: HashMap<String, LoadedSkill>,
    pub(super) mcp_sessions: Vec<McpSession>,
    pub(super) mcp_routes: HashMap<String, (usize, String)>,
    pub(super) tool_defs: Vec<serde_json::Value>,
    knowledge_index: Option<KnowledgeIndex>,
    knowledge_max_chars: usize,
    knowledge_top_k: usize,
    knowledge_ws: String,
    knowledge_embedding_model: String,
    /// The browser may open pages served by this computer (`allowLocalPages`).
    local_pages: bool,
    /// Owner of the background commands of this step, which end with it.
    background_owner: String,
}

/// The step is over, whatever the way: what it left running ends too.
impl Drop for AgentToolbox {
    fn drop(&mut self) {
        let _ = crate::tools::cancel_session_bg_tasks(&self.background_owner);
    }
}

/// Turning on `run_bg_cmd` also gives the agent the tools to look at what it started and stop it.
fn background_tool_definitions() -> Vec<serde_json::Value> {
    let tool = |name: &str, description: &str, properties: serde_json::Value, required: &[&str]| {
        serde_json::json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": { "type": "object", "properties": properties, "required": required }
            }
        })
    };
    vec![
        tool(
            "run_bg_cmd",
            "Starts a command that keeps running, such as a server or a watcher, without waiting for it, and returns a task_id. Everything started this way is stopped when this step ends.",
            serde_json::json!({ "command": { "type": "string", "description": "Command to run in the background, from the workspace root" } }),
            &["command"],
        ),
        tool(
            "bg_task_status",
            "Shows whether a background command is still running and its last output lines.",
            serde_json::json!({
                "task_id": { "type": "string", "description": "The task_id returned by run_bg_cmd. Omit it to list all of them." },
                "tail_lines": { "type": "integer", "description": "How many recent lines to return (default 40)" }
            }),
            &[],
        ),
        tool(
            "kill_bg_task",
            "Stops a background command started with run_bg_cmd.",
            serde_json::json!({ "task_id": { "type": "string", "description": "The task_id to stop" } }),
            &["task_id"],
        ),
    ]
}

fn call_background_tool(
    owner: &str,
    workspace: &str,
    name: &str,
    args: &serde_json::Value,
) -> Option<ToolResult> {
    let text = |key: &str| args.get(key).and_then(|v| v.as_str());
    Some(match name {
        "run_bg_cmd" => {
            match crate::tools::start_bg_task(owner, workspace, text("command").unwrap_or("")) {
                // In a workflow nobody announces the end of the command.
                Ok(message) => ToolResult::success(message.replace(
                    " You will be told when it exits, so do not poll or sleep waiting for it.",
                    "",
                )),
                Err(error) => ToolResult::failed(error),
            }
        }
        "bg_task_status" => {
            let lines = args
                .get("tail_lines")
                .and_then(|v| v.as_u64())
                .unwrap_or(40);
            crate::tools::get_bg_task_status(owner, text("task_id"), lines as usize)
        }
        "kill_bg_task" => crate::tools::kill_bg_task(owner, text("task_id").unwrap_or("")),
        _ => return None,
    })
}

/// The agent node and the workflow it is connected in.
pub(super) struct Wiring<'a> {
    pub(super) node: &'a GraphNode,
    pub(super) graph: &'a WorkflowGraph,
    pub(super) node_map: &'a HashMap<String, &'a GraphNode>,
}

impl AgentToolbox {
    /// Connects the skill, knowledge and MCP nodes wired to the agent and
    /// extends the system prompt and tool list accordingly.
    pub(super) async fn connect(
        wiring: Wiring<'_>,
        ctx: &ExecutionContext,
        node_ws: &str,
        enabled_tools: &[String],
        isolated_mode: bool,
        system_prompt: &mut String,
        log: &impl Fn(u32, LogStreamKind, String),
    ) -> Self {
        let Wiring {
            node,
            graph,
            node_map,
        } = wiring;
        let iter = ctx.iteration;
        // 1. Load connected Skill nodes (inject vs on_demand)
        let skill_nodes = if isolated_mode {
            Vec::new()
        } else {
            find_connected_nodes_by_handle(graph, node_map, &node.id, "skill_ref")
        };
        let mut on_demand_skills: HashMap<String, LoadedSkill> = HashMap::new();
        for sn in skill_nodes {
            let mode = sn.text("mode", "inject");
            let skill_path = sn.text("skillPath", "");
            let inline_body = sn.text("inlineInstructions", "");
            let loaded = if !skill_path.trim().is_empty() && Path::new(&skill_path).exists() {
                load_skill_file(Path::new(&skill_path)).ok()
            } else if !inline_body.trim().is_empty() {
                Some(LoadedSkill {
                    name: sn.data.title.clone(),
                    description: sn.text("description", "Skill inline"),
                    body: inline_body,
                    path: "inline".to_string(),
                })
            } else {
                None
            };

            if let Some(sk) = loaded {
                if mode == "on_demand" {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Skill '{}' registered (on_demand).", sk.name),
                    );
                    system_prompt.push_str(&format!(
                        "\n\n[Skill available on demand: '{}' — {} (use load_skill to read it)]",
                        sk.name, sk.description
                    ));
                    on_demand_skills.insert(sk.name.clone(), sk);
                } else {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Skill '{}' injected into the system prompt.", sk.name),
                    );
                    system_prompt.push_str(&format!("\n\n### Skill: {}\n{}\n", sk.name, sk.body));
                }
            }
        }

        // 2. Connect plugged MCP Server nodes (stdio JSON-RPC 2.0)
        let mcp_nodes = if isolated_mode {
            Vec::new()
        } else {
            find_connected_nodes_by_handle(graph, node_map, &node.id, "mcp_ref")
        };
        let mut mcp_sessions: Vec<McpSession> = Vec::new();
        let mut mcp_routes: HashMap<String, (usize, String)> = HashMap::new();
        let mut tool_defs = tool_definitions(enabled_tools);
        if enabled_tools.iter().any(|tool| tool == "run_bg_cmd") {
            tool_defs.extend(background_tool_definitions());
        }

        if !on_demand_skills.is_empty() {
            tool_defs.push(definition(
                "load_skill",
                "Loads the full instructions of an available skill on demand.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Exact name of the skill" }
                    },
                    "required": ["name"]
                }),
            ));
        }

        // Connected Knowledge Search nodes (via knowledge_ref handle)
        let knowledge_nodes = if isolated_mode {
            Vec::new()
        } else {
            find_connected_nodes_by_handle(graph, node_map, &node.id, "knowledge_ref")
        };
        let mut knowledge_index: Option<KnowledgeIndex> = None;
        let mut knowledge_max_chars: usize = 6000;
        let mut knowledge_top_k: usize = 5;
        let mut knowledge_ws = String::new();
        let mut knowledge_embedding_model = String::new();
        if let Some(kn) = knowledge_nodes.first() {
            let k_ws = effective_workspace(graph, node_map, kn, ctx);
            let k_sub = kn.text("subpath", "");
            knowledge_top_k = kn.number("topK", 5) as usize;
            knowledge_max_chars = kn.number("maxChars", 6000) as usize;
            knowledge_ws = k_ws.clone();
            knowledge_embedding_model = kn.text("embeddingModel", "");
            match build_or_update_index(&k_ws, &k_sub) {
                Ok((idx, stats)) => {
                    log(
                                    iter,
                                    LogStreamKind::System,
                                    format!(
                                        "Knowledge Search connected ({} files, {} chunks, {} reindexed) -> search_knowledge and knowledge_tree tools active.",
                                        stats.total_files, stats.total_chunks, stats.reindexed_files
                                    ),
                                );
                    knowledge_index = Some(idx);
                    system_prompt.push_str(
                                    "\n\n[RAG knowledge base / tree connected]\nYou have `search_knowledge(query, top_k)` to find relevant fragments by BM25 and `knowledge_tree(path)` to see the compact map of files and symbols. Use them first to save context.",
                                );
                    tool_defs.push(definition(
                        "search_knowledge",
                        "Finds relevant code or documentation fragments in the local RAG index (BM25).",
                        serde_json::json!({
                            "type": "object",
                            "properties": {
                                "query": { "type": "string", "description": "Technical query, symbol or concept to look for" },
                                "top_k": { "type": "integer", "description": "Maximum number of fragments (default 5)" }
                            },
                            "required": ["query"]
                        }),
                    ));
                    tool_defs.push(definition(
                        "knowledge_tree",
                        "Returns the compact knowledge tree (main files and symbols) of the repository or a subfolder.",
                        serde_json::json!({
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "Optional subfolder to filter the tree" }
                            }
                        }),
                    ));
                }
                Err(err) => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Could not initialise Knowledge Search: {err}"),
                    );
                }
            }
        }

        for mn in mcp_nodes {
            let mcp_cfg = match mcp_config_from_node(mn) {
                Ok(config) => config,
                Err(err) => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("MCP server '{}' was not connected: {err}.", mn.data.title),
                    );
                    continue;
                }
            };
            log(
                iter,
                LogStreamKind::System,
                format!("Connecting to the MCP server '{}'...", mcp_cfg.name),
            );
            match McpSession::connect(&mcp_cfg, node_ws).await {
                Ok(mut session) => match session.list_tools(&mcp_cfg.allowed_tools).await {
                    Ok(tools) => {
                        let session_idx = mcp_sessions.len();
                        let count = tools.len();
                        for t in tools {
                            let prefixed = mcp_prefixed_tool_name(&session.server_name, &t.name);
                            if mcp_routes.contains_key(&prefixed)
                                || tool_defs.iter().any(|d| {
                                    d["function"]["name"].as_str() == Some(prefixed.as_str())
                                })
                            {
                                continue;
                            }
                            tool_defs.push(definition(
                                prefixed.as_str(),
                                format!("[MCP:{}] {}", session.server_name, t.description),
                                t.input_schema,
                            ));
                            mcp_routes.insert(prefixed, (session_idx, t.name));
                        }
                        log(
                            iter,
                            LogStreamKind::System,
                            format!(
                                "MCP '{}' connected ({count} tools available).",
                                session.server_name
                            ),
                        );
                        mcp_sessions.push(session);
                    }
                    Err(err) => {
                        log(iter, LogStreamKind::Stderr, err);
                    }
                },
                Err(err) => {
                    log(iter, LogStreamKind::Stderr, err);
                }
            }
        }
        Self {
            on_demand_skills,
            mcp_sessions,
            mcp_routes,
            tool_defs,
            knowledge_index,
            knowledge_max_chars,
            knowledge_top_k,
            knowledge_ws,
            knowledge_embedding_model,
            local_pages: node.flag("allowLocalPages", false),
            background_owner: format!("step-{}", crate::headless::generate_random_token()),
        }
    }

    /// Runs one tool call that was already parsed into a JSON object.
    ///
    /// A picture the model can look at is left in `screenshot`, when it is given.
    pub(super) async fn call(
        &mut self,
        name: &str,
        parsed_args: serde_json::Value,
        node_ws: &str,
        backend: &RuntimeBackendKind,
        cancel: &Arc<AtomicBool>,
        screenshots: Option<&mut Vec<String>>,
    ) -> ToolResult {
        if name == "load_skill" {
            let name = parsed_args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            self.on_demand_skills
                .get(name)
                .map(|s| ToolResult::success(format!("# Skill: {}\n{}", s.name, s.body)))
                .unwrap_or_else(|| ToolResult::failed(format!("Skill '{name}' not found.")))
        } else if name == "search_knowledge" {
            if let Some(idx) = &self.knowledge_index {
                let q = parsed_args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let k = parsed_args
                    .get("top_k")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize)
                    .unwrap_or(self.knowledge_top_k);
                let llama_bin =
                    find_installed_binary(backend.clone()).map(|r| PathBuf::from(r.binary_path));
                let (query_vec, vectors) = crate::knowledge::knowledge_vectors(
                    idx,
                    &self.knowledge_ws,
                    q,
                    &self.knowledge_embedding_model,
                    llama_bin.as_deref(),
                )
                .await;
                let out_text = crate::knowledge::search_hybrid_with_vectors(
                    idx,
                    q,
                    k,
                    self.knowledge_max_chars,
                    query_vec.as_deref(),
                    vectors.as_ref(),
                );
                ToolResult::success(out_text)
            } else {
                ToolResult::failed("No Knowledge Search index is connected.")
            }
        } else if name == "knowledge_tree" {
            if let Some(idx) = &self.knowledge_index {
                let sub = parsed_args.get("path").and_then(|v| v.as_str());
                ToolResult::success(build_knowledge_tree(idx, sub, self.knowledge_max_chars))
            } else {
                ToolResult::failed("No Knowledge Search index is connected.")
            }
        } else if let Some((idx, orig_name)) = self.mcp_routes.get(name) {
            match self.mcp_sessions[*idx]
                .call_tool(orig_name, parsed_args)
                .await
            {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::failed(format!("Error MCP: {err}")),
            }
        } else if let Some(result) =
            call_background_tool(&self.background_owner, node_ws, name, &parsed_args)
        {
            result
        } else {
            let out = crate::tools::with_local_pages(
                self.local_pages,
                execute_tool_result_cancellable(node_ws, name, &parsed_args, Some(cancel)),
            )
            .await;
            if let Some(screenshots) = screenshots
                .filter(|_| name == "browser_action" && out.status == ToolStatus::Success)
            {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out.output) {
                    if let Some(shot) = v.get("screenshot").and_then(|s| s.as_str()) {
                        if Path::new(shot).exists() {
                            screenshots.push(crate::inference::keep_image(shot));
                        }
                    }
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{list_bg_tasks, ToolStatus};
    use serde_json::json;

    #[tokio::test]
    async fn background_commands_run_are_seen_and_end_with_the_step() {
        let owner = "step-test";
        let folder = tempfile::tempdir().unwrap();
        let workspace = folder.path().to_str().unwrap();
        let call = |name: &str, args| call_background_tool(owner, workspace, name, &args);
        assert!(call("run_cmd", json!({})).is_none());
        let command = if cfg!(windows) {
            "Write-Output ready; Start-Sleep -Seconds 60"
        } else {
            "echo ready; sleep 60"
        };
        let started = call("run_bg_cmd", json!({ "command": command })).unwrap();
        assert_eq!(started.status, ToolStatus::Success);
        assert!(!started.output.contains("You will be told"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let id = list_bg_tasks(owner)[0].id.clone();
        while !call("bg_task_status", json!({ "task_id": id }))
            .unwrap()
            .output
            .contains("ready")
        {
            assert!(std::time::Instant::now() < deadline, "no output");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(list_bg_tasks(owner)[0].running);
        drop(AgentToolbox {
            on_demand_skills: HashMap::new(),
            mcp_sessions: Vec::new(),
            mcp_routes: HashMap::new(),
            tool_defs: background_tool_definitions(),
            knowledge_index: None,
            knowledge_max_chars: 0,
            knowledge_top_k: 0,
            knowledge_ws: String::new(),
            knowledge_embedding_model: String::new(),
            local_pages: false,
            background_owner: owner.into(),
        });
        assert!(list_bg_tasks(owner).is_empty());
    }
}
