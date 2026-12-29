use super::*;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{ChatMessage, ChatRequest};
use crate::skills::load_skill_file;
use crate::tools;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn array_of<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Vec<&'a Value> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().collect())
        .unwrap_or_default()
}

/// What a patch gets wrong against the current graph.
pub(super) fn patch_problems(
    obj: &serde_json::Map<String, Value>,
    current_graph_json: &str,
) -> Vec<String> {
    let current_val = serde_json::from_str::<Value>(current_graph_json).ok();
    let existing_node_ids: std::collections::HashSet<String> = current_val
        .as_ref()
        .and_then(|v| v.get("nodes"))
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(node_id).collect())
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
    let added_nodes = array_of(obj, "addNodes");
    let added_node_ids: std::collections::HashSet<String> =
        added_nodes.iter().copied().filter_map(node_id).collect();
    let added_edges = array_of(obj, "addEdges");

    let mut problems = Vec::new();
    for u in array_of(obj, "updateNodes") {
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

    for n in &added_nodes {
        let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let kind = node_kind(n);
        if id.is_empty() || kind.is_empty() {
            problems.push("A node in 'addNodes' lacks 'id' or 'data.kind'.".to_string());
            continue;
        }
        if (kind == "agent" || kind == "llm_judge")
            && !has_model_edge(added_edges.iter().copied(), id)
            && !has_model_edge(&existing_edges, id)
        {
            problems.push(format!(
                "The new node '{id}' ({kind}) in 'addNodes' needs an edge in 'addEdges' from the 'local_model' to targetHandle='model_ref'."
            ));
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
    problems
}

/// What a full workflow gets wrong; `Err` when its `nodes` or `edges` array is missing.
pub(super) fn workflow_problems(parsed: &Value) -> Result<Vec<String>, String> {
    let Some(nodes) = parsed.get("nodes").and_then(|v| v.as_array()) else {
        return Err("The JSON is missing the 'nodes' array.".to_string());
    };
    let Some(edges) = parsed.get("edges").and_then(|v| v.as_array()) else {
        return Err("The JSON is missing the 'edges' array.".to_string());
    };
    let mut problems = Vec::new();
    for n in nodes {
        let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let kind = node_kind(n);
        if (kind == "agent" || kind == "llm_judge" || kind == "swarm") && !has_model_edge(edges, id)
        {
            problems.push(format!(
                "Node '{id}' ({kind}) has no 'local_model' connected to the port targetHandle='model_ref'."
            ));
        }
    }
    Ok(problems)
}

/// Folders and files the person attached anywhere in the conversation. The Architect may
/// read them (read-only) even though they live outside its workspace.
pub(super) fn attached_roots(messages: &[ArchitectMessageInput]) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for att in messages.iter().flat_map(|m| m.attachments.iter()) {
        if let Ok(path) = fs::canonicalize(att) {
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    roots
}

/// Resolves a tool `path` to `(base folder, path relative to it)` when it points into an
/// attached folder or at an attached file. A relative path that does not exist in the
/// workspace is looked up in the attached folders.
fn resolve_attached(
    workspace: &str,
    roots: &[std::path::PathBuf],
    raw: &str,
) -> Option<(std::path::PathBuf, String)> {
    let raw = raw.trim();
    let candidate = Path::new(raw);
    let absolute = if candidate.is_absolute() {
        fs::canonicalize(candidate).ok()?
    } else {
        if raw.is_empty() || Path::new(workspace).join(candidate).exists() {
            return None;
        }
        let hit = roots.iter().filter(|r| r.is_dir()).find_map(|r| {
            fs::canonicalize(r.join(candidate))
                .ok()
                .filter(|p| p.starts_with(r))
        })?;
        hit
    };
    for root in roots {
        if root.is_dir() && absolute.starts_with(root) {
            let rel = absolute.strip_prefix(root).ok()?;
            let rel = if rel.as_os_str().is_empty() {
                ".".to_string()
            } else {
                rel.to_string_lossy().to_string()
            };
            return Some((root.clone(), rel));
        }
        if root.is_file() && absolute == *root {
            let base = root.parent()?.to_path_buf();
            return Some((base, root.file_name()?.to_string_lossy().to_string()));
        }
    }
    None
}

pub(super) async fn execute_architect_tool(
    workspace: &str,
    attached: &[std::path::PathBuf],
    skill_info: &ArchitectSkillInfo,
    current_graph_json: &str,
    name: &str,
    args: &Value,
) -> String {
    match name {
        "list_files" | "find_files" | "grep_search" | "read_file" => {
            if let Some((base, rel)) = args
                .get("path")
                .and_then(|v| v.as_str())
                .and_then(|p| resolve_attached(workspace, attached, p))
            {
                let mut patched = args.clone();
                if let Some(obj) = patched.as_object_mut() {
                    obj.insert("path".into(), json!(rel));
                }
                return tools::execute_tool(&base.to_string_lossy(), name, &patched).await;
            }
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
        "simulate_workflow" => {
            // Without a workflow of its own, the one on the canvas is rehearsed.
            let given = args.get("workflow").filter(|v| !v.is_null());
            let canvas = Value::String(current_graph_json.to_string());
            simulate_for_architect(workspace, given.unwrap_or(&canvas), args).await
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

const MAX_REHEARSAL_CHARS: usize = 8_000;

/// Rehearses a proposed workflow for the Architect. Every step works in the canvas's folder,
/// whatever the proposal says, so a rehearsal cannot read files from elsewhere.
pub(super) async fn simulate_for_architect(
    workspace: &str,
    workflow: &Value,
    args: &Value,
) -> String {
    let parsed = match workflow {
        Value::String(text) => serde_json::from_str::<Value>(text),
        other => Ok(other.clone()),
    };
    let mut graph = match parsed {
        Ok(graph) if graph.is_object() => graph,
        _ => return "Error: 'workflow' must be the complete workflow JSON.".to_string(),
    };
    let example = args.get("example").and_then(Value::as_str);
    if let Err(why) = confine(&mut graph, workspace, example, 0) {
        return format!("Error: {why}");
    }
    let graph = match serde_json::from_value(graph) {
        Ok(graph) => graph,
        Err(e) => return format!("Error: the workflow cannot be read: {e}"),
    };
    // One fixture per step: what it would answer, plus the verdict that picks its way out.
    let mut answers = serde_json::Map::new();
    let given = |key: &str| {
        args.get(key)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
    };
    for (step, verdict) in given("verdicts") {
        if verdict.is_object() {
            answers.insert(step.clone(), verdict.clone());
        }
    }
    for (step, answer) in given("answers") {
        let fixture = answers.entry(step.clone()).or_insert_with(|| json!({}));
        fixture["output"] = answer.clone();
    }
    match crate::engine::simulate::simulate_with(graph, &answers).await {
        Ok(seen) => {
            let report = serde_json::to_string(&seen).unwrap_or_default();
            report.chars().take(MAX_REHEARSAL_CHARS).collect()
        }
        Err(why) => format!("Error: {why}"),
    }
}

/// Puts every step of a proposed workflow, sub-workflows included, inside `workspace`: any
/// folder the proposal names for itself is replaced or dropped.
fn confine(
    graph: &mut Value,
    workspace: &str,
    example: Option<&str>,
    depth: u8,
) -> Result<(), String> {
    // Whatever feeds a `workspace_ref` port lends its `path` as the folder to work in.
    let folders: Vec<String> = graph
        .get("edges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| e["targetHandle"] == "workspace_ref")
        .filter_map(|e| e["source"].as_str().map(str::to_string))
        .collect();
    for node in graph
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let kind = node_kind(node).to_string();
        let lends = node["id"]
            .as_str()
            .is_some_and(|id| folders.iter().any(|f| f == id));
        let Some(data) = node.get_mut("data").and_then(Value::as_object_mut) else {
            continue;
        };
        let config = data.entry("config").or_insert_with(|| json!({}));
        let Some(config) = config.as_object_mut() else {
            continue;
        };
        config.remove("workspace");
        if matches!(kind.as_str(), "task_input" | "trigger") {
            config.insert("workspace".into(), json!(workspace));
        }
        if kind == "workspace" || lends {
            config.insert("path".into(), json!(workspace));
        }
        if let (Some(example), "task_input", 0) = (example, kind.as_str(), depth) {
            config.insert("prompt".into(), json!(example));
        }
        if kind != "subgraph" {
            continue;
        }
        if depth >= 8 {
            return Err("sub-workflows are nested too deep".into());
        }
        if !config.get("workflowGraph").is_some_and(Value::is_object) {
            let path = config
                .get("workflowPath")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let raw = crate::engine::subflows::read(workspace, path)
                .map_err(|e| format!("sub-workflow '{path}' cannot be read: {e}"))?;
            let sub: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("sub-workflow '{path}' is invalid: {e}"))?;
            config.insert("workflowGraph".into(), sub);
        }
        if let Some(sub) = config.get_mut("workflowGraph") {
            confine(sub, workspace, example, depth + 1)?;
        }
    }
    Ok(())
}

pub(super) fn is_image_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".bmp")
}

pub(super) fn chat_message(role: impl Into<String>, content: Option<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content,
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
    }
}

pub(super) fn stopped_by_user() -> String {
    "Generation stopped by the user.".to_string()
}

pub(super) fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false)
}

/// What the Architect is told before the conversation: the skill, the node index, the reference
/// for the nodes on the canvas, what the workspace offers and the graph itself.
pub(super) fn architect_system_prompt(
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
pub(super) fn attached_folder_block(p: &Path, fname: &str, att: &str) -> String {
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
        "\n\n<attached_folder name=\"{fname}\" path=\"{att}\" access=\"read-only: list_files, find_files, grep_search and read_file accept paths inside it\">\n{}\n</attached_folder>",
        entries.join("\n")
    )
}

/// The text a message gains for one attachment; images go to `img_paths` when the model can
/// see them.
pub(super) async fn attachment_note(
    att: &str,
    has_mmproj: bool,
    img_paths: &mut Vec<String>,
) -> String {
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
pub(super) async fn conversation_messages(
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
                txt.push_str(&format!("\n[Attachments: {}]", names.join(", ")));
            }
            chat_msgs.push(chat_message(m.role, Some(txt)));
        }
    }
    chat_msgs
}

/// The model the Architect talks to: a cloud model, or the local one on `port`.
pub(super) struct ArchitectBackend<'a> {
    pub(super) llama: &'a LlamaCppManager,
    pub(super) cloud_model: Option<&'a str>,
    pub(super) port: u16,
    pub(super) cancel: Option<&'a Arc<AtomicBool>>,
}

impl ArchitectBackend<'_> {
    pub(super) async fn chat(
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
pub(super) async fn run_architect_tool_call(
    workspace: &str,
    attached: &[std::path::PathBuf],
    skill_info: &ArchitectSkillInfo,
    current_graph_json: &str,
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
    let mut result = execute_architect_tool(
        workspace,
        attached,
        skill_info,
        current_graph_json,
        &call.function.name,
        &args_val,
    )
    .await;
    let duration_ms = started.elapsed().as_millis() as u64;

    // Cap tool output to keep architect context crisp
    if result.len() > 8000 {
        let end = result.floor_char_boundary(8000);
        result = format!("{}\n... [truncated]", &result[..end]);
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
pub(super) fn repair_prompt(is_patch: bool, validation_err: &str) -> String {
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
    let attached = attached_roots(&messages);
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
                            "\nValidating the workflow JSON: fixing {validation_err}...\n"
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
                &attached,
                &skill_info,
                &current_graph_json,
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
