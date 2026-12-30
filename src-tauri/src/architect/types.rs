//! Messages, events and state of the Workflow Designer, and the skill text it starts from.

use super::*;
use crate::custom_nodes::list_custom_nodes;
use crate::ignored::LogFailure;
use crate::skills::{discover_skills, global_skills_dir, load_skill_file, parse_skill_md};
use crate::tools;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
    "python_exec",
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
    pub(super) cancel: Mutex<Option<Arc<AtomicBool>>>,
}

pub struct ArchitectTurnGuard<'a> {
    pub(super) state: &'a ArchitectState,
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
        let mut guard = self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

pub(super) fn workflows_dir() -> PathBuf {
    crate::paths::workflows_dir()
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
            || existing.contains("# Loors Workflow Designer (v9)")
            || existing.contains("# Loors Harness Architect (v8)")
            || existing.contains("# Loors Harness Architect (v7)")
            || existing.contains("# Loors Harness Architect (v6)");
        if old_default {
            fs::write(global_skill.with_extension("md.bak"), &existing)
                .log_failure("seeding the architect skill");
        }
        old_default
    } else {
        false
    };

    if needs_seed {
        fs::create_dir_all(&global_dir).log_failure("seeding the architect skill");
        fs::write(&global_skill, DEFAULT_ARCHITECT_SKILL_MD)
            .log_failure("seeding the architect skill");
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

pub(super) fn scan_models_summary() -> Vec<String> {
    let mut out: Vec<String> = crate::models::scan_local_models_sync()
        .into_iter()
        // It only writes down dictation: a workflow cannot run on it.
        .filter(|m| !crate::inference::transcription::is_speech_file(&m.name))
        .map(|m| format!("- {} ({} MB) => {}", m.name, m.size_mb, m.path))
        .collect();
    out.sort();
    out
}

pub(super) fn scan_workflows_summary() -> Vec<String> {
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

pub(super) fn scan_github_repos_summary() -> Vec<String> {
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
pub(super) fn node_index() -> String {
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
pub(super) fn canvas_node_reference(graph_json: &str) -> String {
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

pub(super) fn architect_tool_definitions() -> Vec<Value> {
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
            "name": "simulate_workflow",
            "description": "Rehearses a workflow: nothing is sent, written or run, and the result lists what each step would have done and how the run ended. Use it to check a workflow you propose against the user's own example before handing it over.",
            "parameters": {
                "type": "object",
                "properties": {
                    "workflow": { "type": "object", "description": "The complete workflow JSON. Omit it to rehearse the one on the canvas." },
                    "example": { "type": "string", "description": "The user's example input; it becomes the task of the run." },
                    "answers": { "type": "object", "description": "What steps that call a model or the outside would answer, by node id, e.g. {\"extract\": {\"amount\": 1200}}. Steps without one answer empty." },
                    "verdicts": { "type": "object", "description": "Which way out a deciding step takes, by node id: {\"route\": name} for llm_dispatcher, {\"passed\": false} for llm_judge or verifier, {\"approved\": false} for human_gate. Without one the success way is taken (dispatcher: fallback)." }
                }
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_skill",
            "description": "Reads the full content of an installed SKILL.md file to learn its exact instructions before adding it to a workflow.",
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

pub(super) fn open_architect_log() -> Option<std::fs::File> {
    let dir = crate::paths::loors_data_dir().join("logs");
    fs::create_dir_all(&dir).log_failure("opening the architect log");
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("architect.log"))
        .ok()
}

pub(super) fn append_architect_log(file: &mut Option<std::fs::File>, line: &str) {
    use std::io::Write;
    if let Some(ref mut f) = file {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

pub(super) fn extract_fenced_blocks(reply: &str) -> Vec<&str> {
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

pub(super) fn validate_architect_workflow_json(
    reply: &str,
    current_graph_json: &str,
) -> Option<(bool, String)> {
    for raw in extract_fenced_blocks(reply) {
        let trimmed = raw.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Some(found) = validate_json_block(trimmed, current_graph_json) {
            return Some(found);
        }
    }
    None
}

/// The first problem in one fenced JSON block, as `(is_patch, problems)`.
pub(super) fn validate_json_block(block: &str, current_graph_json: &str) -> Option<(bool, String)> {
    let parsed: Value = match serde_json::from_str(block) {
        Ok(v) => v,
        Err(e) => {
            // Only flag syntax errors if this block was clearly trying to be a workflow or patch
            let is_patch = block.contains("\"patch\"")
                || block.contains("\"updateNodes\"")
                || block.contains("\"addNodes\"");
            let looks_like_graph =
                is_patch || block.contains("\"nodes\"") || block.contains("\"edges\"");
            return looks_like_graph.then(|| (is_patch, format!("Invalid or truncated JSON: {e}")));
        }
    };
    let obj = parsed.as_object()?;

    let is_patch = obj.get("patch").and_then(|v| v.as_bool()) == Some(true)
        || obj.contains_key("updateNodes")
        || obj.contains_key("addNodes")
        || obj.contains_key("removeNodes")
        || obj.contains_key("addEdges")
        || obj.contains_key("removeEdges");
    if is_patch {
        let problems = patch_problems(obj, current_graph_json);
        return (!problems.is_empty()).then(|| (true, problems.join(" | ")));
    }

    // Ignore small illustrative JSON snippets in conversational replies (neither a full workflow nor a patch)
    let is_full_workflow =
        obj.contains_key("nodes") || obj.contains_key("edges") || obj.contains_key("schemaVersion");
    if !is_full_workflow {
        return None;
    }
    match workflow_problems(&parsed) {
        Ok(problems) => (!problems.is_empty()).then(|| (false, problems.join(" | "))),
        Err(missing) => Some((false, missing)),
    }
}

pub(super) fn node_id(node: &Value) -> Option<String> {
    node.get("id").and_then(|i| i.as_str()).map(str::to_string)
}

pub(super) fn node_kind(node: &Value) -> &str {
    node.get("data")
        .and_then(|d| d.get("kind"))
        .and_then(|k| k.as_str())
        .unwrap_or("")
}

/// Whether some edge in `edges` feeds `id`'s `model_ref` port.
pub(super) fn has_model_edge<'a>(edges: impl IntoIterator<Item = &'a Value>, id: &str) -> bool {
    edges.into_iter().any(|e| {
        e.get("target").and_then(|v| v.as_str()) == Some(id)
            && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
    })
}
