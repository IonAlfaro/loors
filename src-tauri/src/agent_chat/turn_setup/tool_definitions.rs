//! The tools a turn offers, including those of the connected MCP servers.

use super::tool_definitions;
use crate::agent_chat::permissions::{enabled_tools_for_mode, AgentWorkMode};
use crate::agent_chat::types::{AgentChatState, AgentSession, PermissionMode};
use crate::mcp::{load_saved_mcp_servers, mcp_prefixed_tool_name, McpSession};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(in super::super) async fn connect_mcp_servers(
    session: &AgentSession,
    cancel: &Arc<AtomicBool>,
    tool_defs: &mut Vec<Value>,
    mcp_sessions: &mut Vec<McpSession>,
    mcp_tool_routes: &mut std::collections::HashMap<String, (usize, String)>,
) {
    let wait_cancel = || async {
        while !cancel.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    let servers = tokio::select! {
        biased;
        _ = wait_cancel() => Vec::new(),
        result = tokio::task::spawn_blocking(load_saved_mcp_servers) => result.unwrap_or_default(),
    };
    for srv in servers.into_iter().filter(|s| s.enabled) {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let cfg = srv.to_config();
        let connection = tokio::select! {
            biased;
            _ = wait_cancel() => break,
            result = McpSession::connect(&cfg, &session.workspace) => result,
        };
        if let Ok(mut mcp_sess) = connection {
            let discovery = tokio::select! {
                biased;
                _ = wait_cancel() => None,
                result = mcp_sess.list_tools(&cfg.allowed_tools) => Some(result),
            };
            let Some(discovery) = discovery else {
                mcp_sess.abort();
                break;
            };
            if let Ok(tools) = discovery {
                let idx = mcp_sessions.len();
                for t in tools {
                    let prefixed = mcp_prefixed_tool_name(&cfg.name, &t.name);
                    if mcp_tool_routes.contains_key(&prefixed)
                        || tool_defs.iter().any(|definition| {
                            definition["function"]["name"].as_str() == Some(prefixed.as_str())
                        })
                    {
                        continue;
                    }
                    tool_defs.push(crate::tool_rules::definition(
                        prefixed.as_str(),
                        format!("[MCP:{}] {}", cfg.name, t.description),
                        t.input_schema,
                    ));
                    mcp_tool_routes.insert(prefixed, (idx, t.name));
                }
                mcp_sessions.push(mcp_sess);
            }
        }
    }
}

#[cfg_attr(not(windows), allow(unused_variables))]
pub(in super::super) fn build_agent_tool_definitions(
    session: &AgentSession,
    owner_state: &AgentChatState,
    work_mode: AgentWorkMode,
    rag_available: bool,
) -> Vec<Value> {
    // Build tool definitions strictly honoring ReadOnly vs Ask/FullAuto
    let allowed_names = enabled_tools_for_mode(&session.permission_mode);
    let mut tool_defs = tool_definitions(&allowed_names);
    #[cfg(windows)]
    if owner_state.desktop_isolated_enabled
        && session.permission_mode != PermissionMode::ReadOnly
        && work_mode == AgentWorkMode::Agent
    {
        tool_defs.extend(isolated_cmd_tool());
    }
    if rag_available {
        tool_defs.extend(knowledge_tools());
    }
    let writable = session.permission_mode != PermissionMode::ReadOnly;
    tool_defs.extend(planning_and_delegation_tools());
    tool_defs.extend(artifact_tools());
    tool_defs.extend(scheduling_tools(writable));
    tool_defs.extend(background_task_tools(writable));
    tool_defs
}

#[cfg(windows)]
/// The Windows-only tool that runs a script in a private AppContainer.
pub(super) fn isolated_cmd_tool() -> Vec<Value> {
    vec![crate::tool_rules::definition(
        "run_isolated_cmd",
        "Windows desktop only. For operations that require a script, run a PowerShell command in a private AppContainer. Do not use this for ordinary file listing, filename searches, text reads or content searches; use list_files, find_files, read_file or grep_search instead. Requires explicitly selected project-relative files, including intended new files whose parent directories already exist. Requires native user approval every time. Creations, modifications and deletions of selected files become pending review; they are NOT applied automatically. Unlisted paths and directory changes cannot be applied. Do not retry a denied command or bypass review.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "command": {"type":"string","maxLength":4096,"description":"Exact PowerShell script"},
                "files": {"type":"array","minItems":1,"maxItems":16,"items":{"type":"string"},"description":"Exact project-relative file paths to read, create, modify or delete; include all intended new files"}
            },
            "required":["command","files"]
        }),
    )]
}

/// Search and tree tools over the local knowledge index.
pub(super) fn knowledge_tools() -> Vec<Value> {
    vec![
        crate::tool_rules::definition(
            "search_knowledge",
            "Finds code or documentation fragments in the local RAG index (BM25).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Technical query, symbol or concept" },
                    "top_k": { "type": "integer", "description": "Maximum number of fragments (default 5)" }
                },
                "required": ["query"]
            }),
        ),
        crate::tool_rules::definition(
            "knowledge_tree",
            "Returns the knowledge tree (files and symbols) of the repo or a subfolder.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional subfolder" }
                }
            }),
        ),
    ]
}

/// Plan, checklist, subagent and question tools, available in every mode.
pub(super) fn planning_and_delegation_tools() -> Vec<Value> {
    vec![
        // Plan mode only: hands the finished plan to the user, who approves it or asks for changes.
        crate::tool_rules::definition(
            "present_plan",
            "Presents your plan to the user for approval and ends your turn. Call it once, when exploring is done. The user then approves it (it is carried out in Agent mode) or asks for changes.",
            json!({
                "type": "object",
                "properties": {
                    "plan": { "type": "string", "description": "The plan in Markdown: what you understood, the files to create or change, numbered steps, how the result will be checked, and any risk or open question." },
                    "steps": { "type": "array", "items": { "type": "string" }, "description": "The numbered steps as short titles, in order; they become the todo list while the plan is carried out." }
                },
                "required": ["plan"]
            }),
        ),
        // Live task checklist, shown to the user and never enforced.
        crate::tool_rules::definition(
            "update_todo_list",
            "Updates the todo list shown to the user. Send the full ordered list every time; each item has a title and a status ('pending', 'in_progress', 'done' or 'failed'). Use it for work with several steps; nothing checks it.",
            json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "done", "failed"] }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["items"]
            }),
        ),
        // Isolated research subagent tool (clean context window, read-only workspace + RAG + web)
        crate::tool_rules::definition(
            "spawn_subagent",
            "Launches an isolated read-only subagent with a fresh context window to research files, symbols, RAG, git history, or web docs and return a concise summary.",
            json!({
                "type": "object",
                "properties": {
                    "role": { "type": "string", "description": "Short role title, e.g. 'Codebase Researcher'" },
                    "task": { "type": "string", "description": "Detailed research prompt and what to return" },
                    "max_steps": { "type": "integer", "description": "Max tool steps (default 15, max 30)" }
                },
                "required": ["role", "task"]
            }),
        ),
        // Parallel subagents fan-out tool
        crate::tool_rules::definition(
            "spawn_parallel_subagents",
            "Launches multiple isolated read-only subagents concurrently (up to 4) and returns all their reports together.",
            json!({
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "role": { "type": "string" },
                                "task": { "type": "string" },
                                "max_steps": { "type": "integer" }
                            },
                            "required": ["role", "task"]
                        }
                    }
                },
                "required": ["tasks"]
            }),
        ),
        // Structured clickable user question tool
        crate::tool_rules::definition(
            "ask_question",
            "Pauses to ask the user a structured multiple-choice question with clickable options before proceeding.",
            json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "Clear question for the user" },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "2 to 6 concise answer choices"
                    },
                    "allow_multiple": { "type": "boolean", "description": "Allow selecting multiple options (default false)" }
                },
                "required": ["question", "options"]
            }),
        ),
    ]
}

/// Tools for the persistent artifacts (Markdown reports, diagrams, HTML widgets).
pub(super) fn artifact_tools() -> Vec<Value> {
    vec![
        // Persistent Artifacts (Markdown reports, Mermaid diagrams, interactive HTML widgets)
        crate::tool_rules::definition(
            "write_artifact",
            "Creates or updates a rich persistent artifact in .loors/artifacts/ (Markdown .md or interactive HTML .html) and displays it to the user.",
            json!({
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "e.g. 'architecture-plan.md' or 'dashboard.html'" },
                    "title": { "type": "string", "description": "Human-readable title" },
                    "content": { "type": "string", "description": "Full Markdown or standalone HTML content" }
                },
                "required": ["filename", "title", "content"]
            }),
        ),
        crate::tool_rules::definition("list_artifacts", "Lists saved artifacts in .loors/artifacts/.", json!({ "type": "object", "properties": {} })),
    ]
}

/// Scheduled tasks and timers; only the listing is available read-only.
pub(super) fn scheduling_tools(writable: bool) -> Vec<Value> {
    let mut tools = vec![
        // Scheduled tasks / timers
        crate::tool_rules::definition(
            "list_scheduled_tasks",
            "Lists scheduled timers and recurring tasks with their status and last output.",
            json!({ "type": "object", "properties": {} }),
        ),
    ];
    if writable {
        tools.extend([
crate::tool_rules::definition(
    "schedule_task",
    "Schedules a one-shot timer or recurring shell task in the background.",
    json!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "description": "Short task name" },
            "command": { "type": "string", "description": "Shell command to run" },
            "delay_seconds": { "type": "integer", "description": "Initial delay in seconds (default 60)" },
            "interval_seconds": { "type": "integer", "description": "Recurring interval in seconds (0 = one-shot)" },
            "max_runs": { "type": "integer", "description": "Max executions for recurring tasks (default 10)" }
        },
        "required": ["label", "command"]
    }),
),
crate::tool_rules::definition(
    "cancel_scheduled_task",
    "Cancels an active scheduled task by task_id.",
    json!({
        "type": "object",
        "properties": { "task_id": { "type": "string" } },
        "required": ["task_id"]
    }),
),
crate::tool_rules::definition(
    "generate_image",
    "Generates a PNG image using the configured OpenAI-compatible image provider and saves it into .loors/generated/.",
    json!({
        "type": "object",
        "properties": {
            "prompt": { "type": "string", "description": "Detailed visual prompt" },
            "size": { "type": "string", "description": "e.g. '1024x1024' (default)" },
            "model": { "type": "string", "description": "Optional model override (default 'gpt-image-1')" }
        },
        "required": ["prompt"]
    }),
),
        ]);
    }
    tools
}

/// Background process tools; only the status check is available read-only.
pub(super) fn background_task_tools(writable: bool) -> Vec<Value> {
    let mut tools = vec![
        // Background process tools
        crate::tool_rules::definition(
            "bg_task_status",
            "Lists background tasks or reads the status and recent output lines of a specific background task.",
            json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Optional task_id returned by run_bg_cmd. Omit to list all tasks." },
                    "tail_lines": { "type": "integer", "description": "How many recent log lines to return (default 40)" }
                }
            }),
        ),
    ];
    if writable {
        tools.extend([
crate::tool_rules::definition(
    "run_bg_cmd",
    "Starts a shell command in the background (dev server, build, watcher, waiting for CI) without blocking and returns a task_id. When it exits you are told automatically with its exit code and last lines, even if your turn has ended: do not poll or sleep waiting for it. To wait for a condition, run a command that exits once it is met. A task is stopped after 6 hours.",
    json!({
        "type": "object",
        "properties": {
            "command": { "type": "string", "description": "Shell command to run in the background" }
        },
        "required": ["command"]
    }),
),
crate::tool_rules::definition(
    "kill_bg_task",
    "Stops a running background task started with run_bg_cmd.",
    json!({
        "type": "object",
        "properties": {
            "task_id": { "type": "string", "description": "The task_id to terminate" }
        },
        "required": ["task_id"]
    }),
),
        ]);
    }
    tools
}
