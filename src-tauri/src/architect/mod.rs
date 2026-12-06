use crate::custom_nodes::list_custom_nodes;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{ChatMessage, ChatRequest};
use crate::skills::{discover_skills, global_skills_dir, load_skill_file, parse_skill_md};
use crate::tools;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const ALL_AGENT_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "grep_search",
    "code_symbols",
    "binary_inspect",
    "read_file",
    "compare_documents",
    "edit_file",
    "write_file",
    "delete_file",
    "run_cmd",
    "git_diff",
    "git_log",
    "debug_crash",
    "differential_test",
    "web_search",
    "fetch_url",
    "browser_action",
    "sql_query",
    "docker_exec",
    "research_record",
    "research_recall",
];

pub const DEFAULT_ARCHITECT_SKILL_MD: &str = include_str!("skill.md");

#[derive(Debug, Clone, Deserialize)]
pub struct ArchitectMessageInput {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchitectSkillInfo {
    pub name: String,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ArchitectStreamEvent {
    Token {
        is_thinking: bool,
        token: String,
    },
    ToolStarted {
        id: String,
        name: String,
        args_json: String,
    },
    ToolFinished {
        id: String,
        name: String,
        output_preview: String,
        duration_ms: u64,
        status: String,
    },
}

#[derive(Default)]
pub struct ArchitectState {
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

pub struct ArchitectTurnGuard<'a> {
    state: &'a ArchitectState,
    pub cancel: Arc<AtomicBool>,
}

impl Drop for ArchitectTurnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.cancel.lock() {
            if guard
                .as_ref()
                .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel))
            {
                *guard = None;
            }
        }
    }
}

impl ArchitectState {
    pub fn start_guard(&self) -> ArchitectTurnGuard<'_> {
        ArchitectTurnGuard {
            state: self,
            cancel: self.start_turn(),
        }
    }

    pub fn start_turn(&self) -> Arc<AtomicBool> {
        let mut guard = self.cancel.lock().unwrap();
        if let Some(prev) = guard.as_ref() {
            prev.store(true, Ordering::SeqCst);
        }
        let flag = Arc::new(AtomicBool::new(false));
        *guard = Some(flag.clone());
        flag
    }

    pub fn stop_turn(&self) {
        if let Ok(guard) = self.cancel.lock() {
            if let Some(flag) = guard.as_ref() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn clear_turn(&self) {
        if let Ok(mut guard) = self.cancel.lock() {
            *guard = None;
        }
    }
}

fn workflows_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("workflows")
}

pub fn extract_workspace_from_graph(graph_json: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(graph_json) else {
        return ".".to_string();
    };
    if let Some(nodes) = val.get("nodes").and_then(|v| v.as_array()) {
        for n in nodes {
            let kind = n
                .get("data")
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str());
            if kind == Some("task_input") {
                if let Some(ws) = n
                    .get("data")
                    .and_then(|d| d.get("config"))
                    .and_then(|c| c.get("workspace"))
                    .and_then(|w| w.as_str())
                {
                    let trimmed = ws.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
    }
    ".".to_string()
}

pub fn ensure_and_load_architect_skill(workspace: &str) -> (String, ArchitectSkillInfo) {
    // 1. Check workspace override first: <workspace>/.loors/skills/architect-loors/SKILL.md
    if !workspace.trim().is_empty() && workspace != "." {
        let ws_skill = PathBuf::from(workspace)
            .join(".loors")
            .join("skills")
            .join("architect-loors")
            .join("SKILL.md");
        if ws_skill.is_file() {
            if let Ok(loaded) = load_skill_file(&ws_skill) {
                return (
                    loaded.body,
                    ArchitectSkillInfo {
                        name: loaded.name,
                        path: loaded.path,
                        source: "workspace".to_string(),
                    },
                );
            }
        }
    }

    // 2. Global skill: %LOCALAPPDATA%\loors\skills\architect-loors\SKILL.md (auto-seeded and auto-upgraded if old v1)
    let global_dir = global_skills_dir().join("architect-loors");
    let global_skill = global_dir.join("SKILL.md");

    let needs_seed = if !global_skill.is_file() {
        true
    } else if let Ok(existing) = fs::read_to_string(&global_skill) {
        // A copy seeded by an older version (Spanish, or v7 with the whole node catalogue inside)
        // is replaced; the previous file is kept next to it.
        let old_default = existing.contains("# Arquitecto de Arneses Loors")
            || existing.contains("# Loors Harness Architect (v7)")
            || existing.contains("# Loors Harness Architect (v6)");
        if old_default {
            let _ = fs::write(global_skill.with_extension("md.bak"), &existing);
        }
        old_default
    } else {
        false
    };

    if needs_seed {
        let _ = fs::create_dir_all(&global_dir);
        let _ = fs::write(&global_skill, DEFAULT_ARCHITECT_SKILL_MD);
    }

    if let Ok(loaded) = load_skill_file(&global_skill) {
        return (
            loaded.body,
            ArchitectSkillInfo {
                name: loaded.name,
                path: loaded.path,
                source: "global".to_string(),
            },
        );
    }

    // 3. Built-in fallback
    let parsed = parse_skill_md(DEFAULT_ARCHITECT_SKILL_MD, "architect-loors", "builtin");
    (
        parsed.body,
        ArchitectSkillInfo {
            name: parsed.name,
            path: "builtin".to_string(),
            source: "builtin".to_string(),
        },
    )
}

fn scan_models_summary() -> Vec<String> {
    let mut out: Vec<String> = crate::scan_local_models_sync()
        .into_iter()
        .map(|m| format!("- {} ({} MB) => {}", m.name, m.size_mb, m.path))
        .collect();
    out.sort();
    out
}

fn scan_workflows_summary() -> Vec<String> {
    let dir = workflows_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.ends_with(".loors.json"))
            .unwrap_or(false)
        {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .trim_end_matches(".loors.json");
            out.push(format!("- {name} => {}", path.display()));
        }
    }
    out.sort();
    out
}

fn scan_github_repos_summary() -> Vec<String> {
    let mut repos = Vec::new();
    if let Some(docs) = dirs::document_dir() {
        let gh = docs.join("GitHub");
        if let Ok(entries) = fs::read_dir(&gh) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        repos.push(format!("- {name} => {}", p.display()));
                    }
                }
            }
        }
    }
    repos.sort();
    repos
}

pub fn build_environment_inventory(workspace: &str, skill_info: &ArchitectSkillInfo) -> String {
    let models = scan_models_summary();
    let skills = discover_skills(workspace);
    let custom_nodes = list_custom_nodes(workspace);
    let workflows = scan_workflows_summary();
    let repos = scan_github_repos_summary();

    let mut out = String::new();
    out.push_str("## LIVE INVENTORY OF THE USER'S ENVIRONMENT\n");
    out.push_str(&format!("- **Active workspace**: `{workspace}`\n"));
    out.push_str(&format!(
        "- **Active Architect skill**: `{}` ({})\n\n",
        skill_info.path, skill_info.source
    ));

    if !repos.is_empty() {
        out.push_str("### Detected local repositories\n");
        for r in repos.iter().take(25) {
            out.push_str(r);
            out.push('\n');
        }
        out.push('\n');
    }

    out.push_str("### Downloaded local GGUF models\n");
    if models.is_empty() {
        out.push_str("- (none detected yet)\n");
    } else {
        for m in models.iter().take(20) {
            out.push_str(m);
            out.push('\n');
        }
    }

    out.push_str("\n### Available skills (usable in `skill` nodes)\n");
    if skills.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for s in skills.iter().take(30) {
            if s.name == "architect-loors" {
                continue;
            }
            out.push_str(&format!(
                "- `{}` [{}]: {} => {}\n",
                s.name, s.source, s.description, s.path
            ));
        }
    }

    out.push_str("\n### Installed custom nodes (usable in `custom` nodes)\n");
    if custom_nodes.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for cn in custom_nodes.iter().take(30) {
            out.push_str(&format!(
                "- id=`{}` | label=`{}` | runner=`{}`: {}\n",
                cn.id, cn.label, cn.runner, cn.description
            ));
        }
    }

    out.push_str("\n### Saved workflows (usable in `subgraph` nodes)\n");
    if workflows.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for w in workflows.iter().take(30) {
            out.push_str(w);
            out.push('\n');
        }
    }

    out
}

/// The node kinds and their exact ports, generated from the shared workflow contract so the
/// prompt can never disagree with what the editor and the engine accept.
fn node_index() -> String {
    use crate::engine::workflow_contract as contract;
    let mut lines = vec!["## Node kinds and ports (exact names)".to_string()];
    for kind in contract::kinds() {
        let list = |side: &str| contract::ports(kind, side).join(", ");
        let extra = if contract::has_dynamic_dispatcher_outputs(kind) {
            " (+ one output per route, and `fallback`)"
        } else {
            ""
        };
        lines.push(format!(
            "- `{kind}`: in [{}] out [{}]{extra}",
            list("inputs"),
            list("outputs")
        ));
    }
    lines.push(
        "Settings of a node: call `read_node_reference` with its kind. Those of the nodes already on the canvas follow."
            .to_string(),
    );
    lines.join("\n")
}

/// The manual's settings for the node kinds that are already on the canvas, so the model edits
/// them with the real key names without having to ask.
fn canvas_node_reference(graph_json: &str) -> String {
    let Ok(graph) = serde_json::from_str::<Value>(graph_json) else {
        return String::new();
    };
    let mut kinds: Vec<String> = Vec::new();
    for node in graph
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(kind) = node.pointer("/data/kind").and_then(Value::as_str) {
            if !kinds.iter().any(|k| k == kind) {
                kinds.push(kind.to_string());
            }
        }
    }
    if kinds.is_empty() {
        return String::new();
    }
    format!(
        "## Settings of the node kinds on the canvas\n{}",
        crate::manual::node_rows(&kinds)
    )
}

fn architect_tool_definitions() -> Vec<Value> {
    let readonly_ws_tools = vec![
        "list_files".to_string(),
        "find_files".to_string(),
        "grep_search".to_string(),
        "read_file".to_string(),
    ];
    let mut defs = tools::tool_definitions(&readonly_ws_tools);

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "list_loors_capabilities",
            "description": "Returns the detailed catalogue of the native agent tools (with their exact parameters), local models, skills, custom nodes and saved workflows.",
            "parameters": {
                "type": "object",
                "properties": {
                    "filter": {
                        "type": "string",
                        "description": "Optional: 'all' (default), 'tools', 'skills', 'models', 'custom_nodes', 'workflows'"
                    }
                }
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_node_reference",
            "description": "Returns the ports, key settings and notes of the given node kinds (from the built-in manual). Call it before using a node kind you are not sure about; never invent settings.",
            "parameters": {
                "type": "object",
                "properties": {
                    "kinds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Node kinds, e.g. [\"verifier\", \"parallel_map\"]"
                    }
                },
                "required": ["kinds"]
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_manual",
            "description": "Reads the Loors manual built into the application (how each part works and is configured: nodes, human gates, SLA, approval links, Operator Inbox, roles, templates, validators, external RAG, tests, security, environment variables, troubleshooting). With no arguments it returns the topic index. Use `query` to search by words, or `topic` (and optionally `section`) to read a chapter.",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to search for across the whole manual, e.g. 'escalate gate business hours'" },
                    "topic": { "type": "string", "description": "Topic from the index, e.g. 'human-gates', 'node-reference', 'configuration'" },
                    "section": { "type": "string", "description": "Part of the title of a section inside the topic, e.g. 'Four eyes'" }
                }
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_skill",
            "description": "Reads the full content of an installed SKILL.md file to learn its exact instructions before adding it to a harness.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Exact path to the SKILL.md (taken from the inventory or from list_loors_capabilities)"
                    }
                },
                "required": ["path"]
            }
        }
    }));

    defs
}

fn open_architect_log() -> Option<std::fs::File> {
    let dir = dirs::data_local_dir()?.join("loors").join("logs");
    let _ = fs::create_dir_all(&dir);
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("architect.log"))
        .ok()
}

fn append_architect_log(file: &mut Option<std::fs::File>, line: &str) {
    use std::io::Write;
    if let Some(ref mut f) = file {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

fn extract_fenced_blocks(reply: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = reply;
    while let Some(start) = rest.find("```") {
        let after_ticks = &rest[start + 3..];
        let body_start = match after_ticks.find('\n') {
            Some(nl) => &after_ticks[nl + 1..],
            None => break,
        };
        let Some(end) = body_start.find("```") else {
            // Unclosed fenced block — still return it so truncated JSON gets caught
            blocks.push(body_start.trim());
            break;
        };
        blocks.push(body_start[..end].trim());
        rest = &body_start[end + 3..];
    }
    blocks
}

fn validate_architect_workflow_json(
    reply: &str,
    current_graph_json: &str,
) -> Option<(bool, String)> {
    for raw in extract_fenced_blocks(reply) {
        let trimmed = raw.trim();
        if !trimmed.starts_with('{') {
            continue;
        }

        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                // Only flag syntax errors if this block was clearly trying to be a workflow or patch
                let looks_like_graph = trimmed.contains("\"nodes\"")
                    || trimmed.contains("\"edges\"")
                    || trimmed.contains("\"patch\"")
                    || trimmed.contains("\"updateNodes\"")
                    || trimmed.contains("\"addNodes\"");
                if looks_like_graph {
                    let is_patch = trimmed.contains("\"patch\"")
                        || trimmed.contains("\"updateNodes\"")
                        || trimmed.contains("\"addNodes\"");
                    return Some((is_patch, format!("Invalid or truncated JSON: {e}")));
                }
                continue;
            }
        };

        let Some(obj) = parsed.as_object() else {
            continue;
        };

        let is_patch = obj.get("patch").and_then(|v| v.as_bool()) == Some(true)
            || obj.contains_key("updateNodes")
            || obj.contains_key("addNodes")
            || obj.contains_key("removeNodes")
            || obj.contains_key("addEdges")
            || obj.contains_key("removeEdges");

        if is_patch {
            let current_val = serde_json::from_str::<Value>(current_graph_json).ok();
            let existing_node_ids: std::collections::HashSet<String> = current_val
                .as_ref()
                .and_then(|v| v.get("nodes"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|n| n.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let existing_edges: Vec<Value> = current_val
                .as_ref()
                .and_then(|v| v.get("edges"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            let removed_node_ids: std::collections::HashSet<String> = obj
                .get("removeNodes")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let added_nodes: Vec<&Value> = obj
                .get("addNodes")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().collect())
                .unwrap_or_default();
            let added_node_ids: std::collections::HashSet<String> = added_nodes
                .iter()
                .filter_map(|n| n.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                .collect();
            let added_edges: Vec<&Value> = obj
                .get("addEdges")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().collect())
                .unwrap_or_default();

            let mut problems = Vec::new();
            if let Some(updates) = obj.get("updateNodes").and_then(|v| v.as_array()) {
                for u in updates {
                    let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        problems.push("An 'updateNodes' entry has no 'id'.".to_string());
                    } else if !existing_node_ids.is_empty()
                        && !existing_node_ids.contains(id)
                        && !added_node_ids.contains(id)
                    {
                        problems.push(format!(
                            "updateNodes refers to node '{id}', which does not exist in the current graph."
                        ));
                    }
                }
            }

            for n in &added_nodes {
                let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let kind = n
                    .get("data")
                    .and_then(|d| d.get("kind"))
                    .and_then(|k| k.as_str())
                    .unwrap_or("");
                if id.is_empty() || kind.is_empty() {
                    problems.push("A node in 'addNodes' lacks 'id' or 'data.kind'.".to_string());
                    continue;
                }
                if kind == "agent" || kind == "llm_judge" {
                    let has_model = added_edges.iter().any(|e| {
                        e.get("target").and_then(|v| v.as_str()) == Some(id)
                            && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                    }) || existing_edges.iter().any(|e| {
                        e.get("target").and_then(|v| v.as_str()) == Some(id)
                            && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                    });
                    if !has_model {
                        problems.push(format!(
                            "The new node '{id}' ({kind}) in 'addNodes' needs an edge in 'addEdges' from the 'local_model' to targetHandle='model_ref'."
                        ));
                    }
                }
            }

            // Verify addEdges reference nodes that will exist after the patch
            if !existing_node_ids.is_empty() {
                let mut valid_after: std::collections::HashSet<String> = existing_node_ids
                    .difference(&removed_node_ids)
                    .cloned()
                    .collect();
                valid_after.extend(added_node_ids.iter().cloned());
                for e in &added_edges {
                    let src = e.get("source").and_then(|v| v.as_str()).unwrap_or("");
                    let tgt = e.get("target").and_then(|v| v.as_str()).unwrap_or("");
                    if !src.is_empty() && !valid_after.contains(src) {
                        problems.push(format!(
                            "addEdges refers to source='{src}', which does not exist in the graph."
                        ));
                    }
                    if !tgt.is_empty() && !valid_after.contains(tgt) {
                        problems.push(format!(
                            "addEdges refers to target='{tgt}', which does not exist in the graph."
                        ));
                    }
                }
            }

            if !problems.is_empty() {
                return Some((true, problems.join(" | ")));
            }
            continue;
        }

        // Ignore small illustrative JSON snippets in conversational replies (neither a full workflow nor a patch)
        let is_full_workflow = obj.contains_key("nodes")
            || obj.contains_key("edges")
            || obj.contains_key("schemaVersion");
        if !is_full_workflow {
            continue;
        }

        let Some(nodes) = parsed.get("nodes").and_then(|v| v.as_array()) else {
            return Some((false, "The JSON is missing the 'nodes' array.".to_string()));
        };
        let Some(edges) = parsed.get("edges").and_then(|v| v.as_array()) else {
            return Some((false, "The JSON is missing the 'edges' array.".to_string()));
        };

        let mut problems = Vec::new();
        for n in nodes {
            let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let kind = n
                .get("data")
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("");
            if kind == "agent" || kind == "llm_judge" || kind == "swarm" {
                let has_model = edges.iter().any(|e| {
                    e.get("target").and_then(|v| v.as_str()) == Some(id)
                        && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                });
                if !has_model {
                    problems.push(format!(
                        "Node '{id}' ({kind}) has no 'local_model' connected to the port targetHandle='model_ref'."
                    ));
                }
            }
        }

        if !problems.is_empty() {
            return Some((false, problems.join(" | ")));
        }
    }

    None
}

async fn execute_architect_tool(
    workspace: &str,
    skill_info: &ArchitectSkillInfo,
    name: &str,
    args: &Value,
) -> String {
    match name {
        "list_files" | "find_files" | "grep_search" | "read_file" => {
            // Allow inspecting an external project folder mentioned by the user (read-only)
            if let Some(p_str) = args.get("path").and_then(|v| v.as_str()) {
                let p = Path::new(p_str.trim());
                if p.is_absolute() && p.exists() {
                    if name == "list_files" && p.is_dir() {
                        let mut patched = args.clone();
                        if let Some(obj) = patched.as_object_mut() {
                            obj.insert("path".into(), json!("."));
                        }
                        return tools::execute_tool(&p.to_string_lossy(), name, &patched).await;
                    }
                    if name == "grep_search" {
                        let base = if p.is_dir() {
                            p.to_path_buf()
                        } else {
                            p.parent().unwrap_or(p).to_path_buf()
                        };
                        let mut patched = args.clone();
                        if let Some(obj) = patched.as_object_mut() {
                            let rel = if p.is_dir() {
                                ".".to_string()
                            } else {
                                p.file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or(".")
                                    .to_string()
                            };
                            obj.insert("path".into(), json!(rel));
                        }
                        return tools::execute_tool(&base.to_string_lossy(), name, &patched).await;
                    }
                }
            }
            tools::execute_tool(workspace, name, args).await
        }
        "list_loors_capabilities" => {
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("all");
            let mut sections = Vec::new();

            if filter == "all" || filter == "tools" {
                let all_names: Vec<String> =
                    ALL_AGENT_TOOLS.iter().map(|s| s.to_string()).collect();
                let defs = tools::tool_definitions(&all_names);
                let mut lines = vec![format!("=== {} NATIVE AGENT TOOLS ===", defs.len())];
                for d in defs {
                    if let Some(f) = d.get("function") {
                        let tname = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let desc = f.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        let params = f
                            .get("parameters")
                            .and_then(|p| p.get("properties"))
                            .and_then(|p| p.as_object())
                            .map(|obj| obj.keys().cloned().collect::<Vec<_>>().join(", "))
                            .unwrap_or_default();
                        lines.push(format!("- {tname}({params}): {desc}"));
                    }
                }
                sections.push(lines.join("\n"));
            }

            if filter != "tools" {
                sections.push(build_environment_inventory(workspace, skill_info));
            }

            sections.join("\n\n")
        }
        "read_node_reference" => {
            let kinds: Vec<String> = match args.get("kinds") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                Some(Value::String(one)) => one.split(',').map(|k| k.trim().to_string()).collect(),
                _ => Vec::new(),
            };
            crate::manual::node_rows(&kinds)
        }
        "read_manual" => {
            let text = |key: &str| args.get(key).and_then(|v| v.as_str());
            crate::manual::answer(text("topic"), text("section"), text("query"))
        }
        "read_skill" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return "Error: the 'path' parameter is missing.".to_string();
            };
            let p = Path::new(path_str);
            let is_skill_md = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                .unwrap_or(false);
            if !is_skill_md {
                return "Error: read_skill can only read SKILL.md files.".to_string();
            }
            match load_skill_file(p) {
                Ok(loaded) => format!(
                    "Skill: {}\nDescription: {}\nPath: {}\n\n{}",
                    loaded.name, loaded.description, loaded.path, loaded.body
                ),
                Err(e) => e,
            }
        }
        other => format!("Tool not allowed for the Architect: {other}"),
    }
}

fn is_image_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".bmp")
}

fn chat_message(role: impl Into<String>, content: Option<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content,
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
    }
}

fn stopped_by_user() -> String {
    "Generation stopped by the user.".to_string()
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false)
}

/// What the Architect is told before the conversation: the skill, the node index, the reference
/// for the nodes on the canvas, what the workspace offers and the graph itself.
fn architect_system_prompt(
    skill_body: &str,
    skill_info: &ArchitectSkillInfo,
    workspace: &str,
    current_graph_json: &str,
) -> String {
    let inventory = build_environment_inventory(workspace, skill_info);
    let compact_graph = serde_json::from_str::<Value>(current_graph_json)
        .and_then(|v| serde_json::to_string(&v))
        .unwrap_or_else(|_| current_graph_json.to_string());
    format!(
        "{skill_body}\n\n{index}\n\n{canvas_reference}\n\n{inventory}\n\n## CURRENT GRAPH ON THE CANVAS\n```json\n{compact_graph}\n```",
        index = node_index(),
        canvas_reference = canvas_node_reference(current_graph_json),
    )
}

/// Lists a folder the person attached, without the usual noise.
fn attached_folder_block(p: &Path, fname: &str, att: &str) -> String {
    let mut entries = Vec::new();
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten().take(40) {
            let n = e.file_name().to_string_lossy().to_string();
            if n == ".git" || n == "node_modules" || n == "target" {
                continue;
            }
            let is_d = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            entries.push(if is_d { format!("{n}/") } else { n });
        }
    }
    entries.sort();
    format!(
        "\n\n<attached_folder name=\"{fname}\" path=\"{att}\">\n{}\n</attached_folder>",
        entries.join("\n")
    )
}

/// The text a message gains for one attachment; images go to `img_paths` when the model can
/// see them.
async fn attachment_note(att: &str, has_mmproj: bool, img_paths: &mut Vec<String>) -> String {
    let p = Path::new(att);
    let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or(att);
    if p.is_dir() {
        attached_folder_block(p, fname, att)
    } else if is_image_file(att) {
        if has_mmproj {
            img_paths.push(att.to_string());
            format!("\n\n[Image attached for vision: `{fname}` ({att})]")
        } else {
            format!(
                "\n\n[Image attached: `{fname}` ({att}). Note: the current model has no multimodal mmproj projector configured.]"
            )
        }
    } else {
        match crate::tools::docs::read_document_or_text(p).await {
            Ok(doc_text) => {
                let snippet: String = doc_text.chars().take(6000).collect();
                format!(
                    "\n\n<attached_file name=\"{fname}\" path=\"{att}\">\n{snippet}\n</attached_file>"
                )
            }
            Err(err) => format!("\n\n[Attached file `{fname}` ({att}): read error: {err}]"),
        }
    }
}

/// The conversation so far as chat messages. Only the newest user message gets its attachments
/// read; older ones just name them.
async fn conversation_messages(
    system_prompt: String,
    messages: Vec<ArchitectMessageInput>,
    has_mmproj: bool,
) -> Vec<ChatMessage> {
    let mut chat_msgs = vec![chat_message("system", Some(system_prompt))];
    let total_msgs = messages.len();
    for (idx, m) in messages.into_iter().enumerate() {
        let is_latest_user = idx + 1 == total_msgs && m.role == "user";
        let mut txt = m.content;
        if is_latest_user && !m.attachments.is_empty() {
            let mut img_paths = Vec::new();
            for att in &m.attachments {
                txt.push_str(&attachment_note(att, has_mmproj, &mut img_paths).await);
            }
            let mut message = chat_message(m.role, Some(txt));
            message.image_paths = img_paths;
            chat_msgs.push(message);
        } else {
            if !m.attachments.is_empty() {
                let names: Vec<String> = m
                    .attachments
                    .iter()
                    .map(|a| {
                        Path::new(a)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(a)
                            .to_string()
                    })
                    .collect();
                txt.push_str(&format!("\n[Adjuntos: {}]", names.join(", ")));
            }
            chat_msgs.push(chat_message(m.role, Some(txt)));
        }
    }
    chat_msgs
}

/// The model the Architect talks to: a cloud model, or the local one on `port`.
struct ArchitectBackend<'a> {
    llama: &'a LlamaCppManager,
    cloud_model: Option<&'a str>,
    port: u16,
    cancel: Option<&'a Arc<AtomicBool>>,
}

impl ArchitectBackend<'_> {
    async fn chat(
        &self,
        req: ChatRequest,
        on_event: &mut impl FnMut(ArchitectStreamEvent),
    ) -> Result<crate::inference::ChatResponse, String> {
        let on_token = |is_thinking: bool, tok: &str| {
            on_event(ArchitectStreamEvent::Token {
                is_thinking,
                token: tok.to_string(),
            });
        };
        if let Some(cm) = self.cloud_model {
            crate::inference::cloud::chat_stream_cloud(cm, req, self.cancel, on_token).await
        } else {
            self.llama
                .chat_stream(self.port, req, self.cancel, on_token)
                .await
        }
    }
}

/// Runs one tool the Architect asked for and returns the message that carries its result.
async fn run_architect_tool_call(
    workspace: &str,
    skill_info: &ArchitectSkillInfo,
    call: &crate::inference::ToolCall,
    log_file: &mut Option<std::fs::File>,
    on_event: &mut impl FnMut(ArchitectStreamEvent),
) -> ChatMessage {
    let preview_args: String = call.function.arguments.chars().take(160).collect();
    append_architect_log(
        log_file,
        &format!("[TOOL] {}({})", call.function.name, preview_args),
    );
    on_event(ArchitectStreamEvent::ToolStarted {
        id: call.id.clone(),
        name: call.function.name.clone(),
        args_json: call.function.arguments.clone(),
    });

    let started = Instant::now();
    let args_val: Value =
        serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
    let mut result =
        execute_architect_tool(workspace, skill_info, &call.function.name, &args_val).await;
    let duration_ms = started.elapsed().as_millis() as u64;

    // Cap tool output to keep architect context crisp
    if result.len() > 8000 {
        let end = result.floor_char_boundary(8000);
        result = format!("{}\n... [truncado]", &result[..end]);
    }
    let status = if result.starts_with("Error:") || result.starts_with("Tool not allowed") {
        "error"
    } else {
        "success"
    };
    let out_preview: String = result.chars().take(1200).collect();
    append_architect_log(
        log_file,
        &format!(
            "[TOOL RESULT] {}",
            result.chars().take(300).collect::<String>()
        ),
    );
    on_event(ArchitectStreamEvent::ToolFinished {
        id: call.id.clone(),
        name: call.function.name.clone(),
        output_preview: out_preview,
        duration_ms,
        status: status.to_string(),
    });

    let mut message = chat_message("tool", Some(result));
    message.tool_call_id = Some(call.id.clone());
    message
}

/// What to tell the model when the JSON it produced did not validate.
fn repair_prompt(is_patch: bool, validation_err: &str) -> String {
    if is_patch {
        format!(
            "The surgical JSON patch has a validation error: {validation_err}. Fix only the ```json ... ``` block with \"patch\": true (do NOT regenerate the whole graph)."
        )
    } else {
        format!(
            "The generated JSON has a validation error: {validation_err}. Fix the JSON and return the complete, valid ```json ... ``` block."
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_architect_chat<F>(
    llama: &LlamaCppManager,
    cloud_model: Option<&str>,
    port: u16,
    has_mmproj: bool,
    reasoning_effort: Option<String>,
    messages: Vec<ArchitectMessageInput>,
    current_graph_json: String,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_event: F,
) -> Result<String, String>
where
    F: FnMut(ArchitectStreamEvent),
{
    let run_started = Instant::now();
    let workspace = extract_workspace_from_graph(&current_graph_json);
    let (skill_body, skill_info) = ensure_and_load_architect_skill(&workspace);
    let system_prompt =
        architect_system_prompt(&skill_body, &skill_info, &workspace, &current_graph_json);
    let mut chat_msgs = conversation_messages(system_prompt, messages, has_mmproj).await;
    let backend = ArchitectBackend {
        llama,
        cloud_model,
        port,
        cancel,
    };

    let mut log_file = open_architect_log();
    append_architect_log(
        &mut log_file,
        &format!("[ARCHITECT START] workspace={workspace}"),
    );

    let tool_defs = architect_tool_definitions();
    let max_tool_steps = 10usize;
    let mut self_repair_attempts = 0u8;

    for step in 0..=max_tool_steps {
        if is_cancelled(cancel) {
            return Err(stopped_by_user());
        }
        let allow_tools = step < max_tool_steps;
        append_architect_log(
            &mut log_file,
            &format!(
                "[+{:.1}s][STEP {step}] allow_tools={allow_tools} effort={:?}",
                run_started.elapsed().as_secs_f32(),
                reasoning_effort
            ),
        );

        let req = ChatRequest {
            messages: chat_msgs.clone(),
            tools: if allow_tools {
                tool_defs.clone()
            } else {
                Vec::new()
            },
            temperature: 0.25,
            top_p: Some(0.95),
            max_tokens: None,
            min_p: None,
            repeat_penalty: None,
            seed: None,
            reasoning_effort: reasoning_effort.clone(),
        };
        let resp = backend.chat(req, &mut on_event).await?;

        if is_cancelled(cancel) {
            return Err(stopped_by_user());
        }

        if resp.tool_calls.is_empty() || !allow_tools {
            append_architect_log(
                &mut log_file,
                &format!(
                    "[REPLY len={} finish_reason={:?}]\n{}",
                    resp.content.len(),
                    resp.finish_reason,
                    resp.content
                ),
            );
            if let Some((is_patch, validation_err)) =
                validate_architect_workflow_json(&resp.content, &current_graph_json)
            {
                if self_repair_attempts < 1 && step < max_tool_steps {
                    self_repair_attempts += 1;
                    append_architect_log(
                        &mut log_file,
                        &format!("[AUTO-REPAIR patch={is_patch}] {validation_err}"),
                    );
                    on_event(ArchitectStreamEvent::Token {
                        is_thinking: true,
                        token: format!(
                            "\nValidating the harness JSON: fixing {validation_err}...\n"
                        ),
                    });
                    chat_msgs.push(chat_message("assistant", Some(resp.content)));
                    chat_msgs.push(chat_message(
                        "user",
                        Some(repair_prompt(is_patch, &validation_err)),
                    ));
                    continue;
                }
            }
            return Ok(resp.content);
        }

        let mut asked = chat_message(
            "assistant",
            (!resp.content.is_empty()).then_some(resp.content),
        );
        asked.tool_calls = Some(resp.tool_calls.clone());
        chat_msgs.push(asked);

        for call in &resp.tool_calls {
            if is_cancelled(cancel) {
                return Err(stopped_by_user());
            }
            let result = run_architect_tool_call(
                &workspace,
                &skill_info,
                call,
                &mut log_file,
                &mut on_event,
            )
            .await;
            chat_msgs.push(result);
        }
    }

    Ok("The Architect's reply could not be completed.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_workspace_from_graph_json() {
        let json = r#"{
            "schemaVersion": 1,
            "name": "Test",
            "nodes": [
                { "id": "1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "task_input", "title": "In", "status": "idle", "config": { "workspace": "C:/repo/demo", "prompt": "hi" } } }
            ],
            "edges": []
        }"#;
        assert_eq!(extract_workspace_from_graph(json), "C:/repo/demo");
        assert_eq!(extract_workspace_from_graph("{}"), ".");
    }

    #[test]
    fn default_architect_skill_parses_cleanly() {
        let parsed = parse_skill_md(DEFAULT_ARCHITECT_SKILL_MD, "fallback", "builtin");
        assert_eq!(parsed.name, "architect-loors");
        assert!(parsed.body.contains("{{current_prompt}}"));
        assert!(parsed.body.contains("list_loors_capabilities"));
        assert!(parsed.body.contains("\"patch\": true"));
    }

    #[test]
    fn the_system_prompt_lists_every_node_but_documents_only_those_on_the_canvas() {
        let index = node_index();
        for kind in crate::engine::workflow_contract::kinds() {
            assert!(
                index.contains(&format!("`{kind}`: in [")),
                "{kind} missing from the node index"
            );
        }
        // The base prompt plus the index stays small; the settings come on demand.
        let base = DEFAULT_ARCHITECT_SKILL_MD.len() + index.len();
        assert!(base < 18_000, "the base prompt grew to {base} characters");
        assert!(
            !DEFAULT_ARCHITECT_SKILL_MD.contains("imapHost"),
            "node settings belong in the manual, not in the prompt"
        );

        let graph = r#"{"nodes":[{"id":"a","data":{"kind":"verifier"}},{"id":"b","data":{"kind":"verifier"}},{"id":"c","data":{"kind":"shell"}}],"edges":[]}"#;
        let reference = canvas_node_reference(graph);
        assert!(reference.contains("`verifier`") && reference.contains("`shell`"));
        assert!(!reference.contains("`email`"));
        assert_eq!(canvas_node_reference("{}"), "");
        assert!(canvas_node_reference("not json").is_empty());
    }

    #[test]
    fn validator_ignores_conversational_json_snippets_and_validates_patches() {
        let current = r#"{
            "schemaVersion": 1,
            "name": "Demo",
            "nodes": [
                { "id": "m-1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "local_model", "title": "Model", "status": "idle", "config": {} } },
                { "id": "a-1", "type": "loorsNode", "position": {"x":300,"y":0}, "data": { "kind": "agent", "title": "Agent", "status": "idle", "config": {} } }
            ],
            "edges": [
                { "id": "e-1", "source": "m-1", "sourceHandle": "model_ref", "target": "a-1", "targetHandle": "model_ref" }
            ]
        }"#;

        // Illustrative config snippet in a Q&A answer must NOT trigger auto-repair
        let qa_reply = "You can change the timeout like this:\n```json\n{\"timeoutSec\": 300}\n```";
        assert!(validate_architect_workflow_json(qa_reply, current).is_none());

        // Valid surgical patch
        let good_patch = "Listo:\n```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"a-1\", \"config\": {\"maxSteps\": 8}}]}\n```";
        assert!(validate_architect_workflow_json(good_patch, current).is_none());

        // Invalid surgical patch targeting nonexistent node
        let bad_target = "```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"missing\", \"config\": {}}]}\n```";
        let err = validate_architect_workflow_json(bad_target, current).unwrap();
        assert!(err.0);
        assert!(err.1.contains("missing"));

        // Invalid surgical patch adding agent without model_ref edge
        let bad_agent = "```json\n{\"patch\": true, \"addNodes\": [{\"id\": \"a-2\", \"type\": \"loorsNode\", \"position\": {\"x\": 600, \"y\": 0}, \"data\": {\"kind\": \"agent\", \"title\": \"New\", \"status\": \"idle\", \"config\": {}}} ]}\n```";
        let err2 = validate_architect_workflow_json(bad_agent, current).unwrap();
        assert!(err2.0);
        assert!(err2.1.contains("model_ref"));

        // Multi-block reply: snippet first, patch with dangling edge second -> still caught
        let multi = "Ejemplo:\n```json\n{\"timeoutSec\": 120}\n```\nParche:\n```json\n{\"patch\": true, \"addEdges\": [{\"id\": \"e-bad\", \"source\": \"a-1\", \"target\": \"ghost\"}]}\n```";
        let err3 = validate_architect_workflow_json(multi, current).unwrap();
        assert!(err3.0);
        assert!(err3.1.contains("ghost"));
    }
}
