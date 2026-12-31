//! Defines Agent Mode tools and connects MCP tools.

use super::*;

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
    let configured = servers
        .into_iter()
        .filter(|server| server.enabled)
        .map(|server| server.to_config());
    for cfg in session.editor_mcp.iter().cloned().chain(configured) {
        if cancel.load(Ordering::Acquire) {
            break;
        }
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
                    tool_defs.push(json!({
                        "type": "function",
                        "function": {
                            "name": prefixed,
                            "description": format!("[MCP:{}] {}", cfg.name, t.description),
                            "parameters": t.input_schema,
                        }
                    }));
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
    vec![json!({
                "type": "function",
                "function": {
                    "name": "run_isolated_cmd",
                    "description": "Windows desktop only. For operations that require a script, run a PowerShell command in a private AppContainer. Do not use this for ordinary file listing, filename searches, text reads or content searches; use list_files, find_files, read_file or grep_search instead. Requires explicitly selected project-relative files, including intended new files whose parent directories already exist. Requires native user approval every time. Creations, modifications and deletions of selected files become pending review; they are NOT applied automatically. Unlisted paths and directory changes cannot be applied. Do not retry a denied command or bypass review.",
                    "parameters": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "command": {"type":"string","maxLength":4096,"description":"Exact PowerShell script"},
                            "files": {"type":"array","minItems":1,"maxItems":16,"items":{"type":"string"},"description":"Exact project-relative file paths to read, create, modify or delete; include all intended new files"}
                        },
                        "required":["command","files"]
                    }
                }
    })]
}

/// Search and tree tools over the local knowledge index.
pub(super) fn knowledge_tools() -> Vec<Value> {
    vec![
        json!({
                    "type": "function",
                    "function": {
                        "name": "search_knowledge",
                        "description": "Finds code or documentation fragments in the local RAG index (BM25).",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string", "description": "Technical query, symbol or concept" },
                                "top_k": { "type": "integer", "description": "Maximum number of fragments (default 5)" }
                            },
                            "required": ["query"]
                        }
                    }
        }),
        json!({
                    "type": "function",
                    "function": {
                        "name": "knowledge_tree",
                        "description": "Returns the knowledge tree (files and symbols) of the repo or a subfolder.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "Optional subfolder" }
                            }
                        }
                    }
        }),
    ]
}

/// Plan, checklist, subagent and question tools, available in every mode.
pub(super) fn planning_and_delegation_tools() -> Vec<Value> {
    vec![
        // Plan mode only: hands the finished plan to the user, who approves it or asks for changes.
        json!({
                "type": "function",
                "function": {
                    "name": "present_plan",
                    "description": "Presents your plan to the user for approval and ends your turn. Call it once, when exploring is done. The user then approves it (it is carried out in Agent mode) or asks for changes.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "plan": { "type": "string", "description": "The plan in Markdown: what you understood, the files to create or change, numbered steps, how the result will be checked, and any risk or open question." },
                            "steps": { "type": "array", "items": { "type": "string" }, "description": "The numbered steps as short titles, in order; they become the todo list while the plan is carried out." }
                        },
                        "required": ["plan"]
                    }
                }
        }),
        // Live task checklist, shown to the user and never enforced.
        json!({
                "type": "function",
                "function": {
                    "name": "update_todo_list",
                    "description": "Updates the todo list shown to the user. Send the full ordered list every time; each item has a title and a status ('pending', 'in_progress', 'done' or 'failed'). Use it for work with several steps; nothing checks it.",
                    "parameters": {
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
                    }
                }
        }),
        // Isolated research subagent tool (clean context window, read-only workspace + RAG + web)
        json!({
                "type": "function",
                "function": {
                    "name": "spawn_subagent",
                    "description": "Launches an isolated read-only subagent with a fresh context window to research files, symbols, RAG, git history, or web docs and return a concise summary.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "role": { "type": "string", "description": "Short role title, e.g. 'Codebase Researcher'" },
                            "task": { "type": "string", "description": "Detailed research prompt and what to return" },
                            "agent": { "type": "string", "description": "One of the agents of the project, when there are any" },
                            "max_steps": { "type": "integer", "description": "Max tool steps (default 15, max 30)" }
                        },
                        "required": ["role", "task"]
                    }
                }
        }),
        // Parallel subagents fan-out tool
        json!({
                "type": "function",
                "function": {
                    "name": "spawn_parallel_subagents",
                    "description": "Launches multiple isolated read-only subagents concurrently (up to 4) and returns all their reports together.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "tasks": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "role": { "type": "string" },
                                        "task": { "type": "string" },
                                        "agent": { "type": "string" },
                                        "max_steps": { "type": "integer" }
                                    },
                                    "required": ["role", "task"]
                                }
                            }
                        },
                        "required": ["tasks"]
                    }
                }
        }),
        // Agents that write, each in a copy of the project
        json!({
                "type": "function",
                "function": {
                    "name": "start_worker",
                    "description": "Starts an agent that can edit files and run commands in its own copy of the project while you go on with something else. Use it for a separate piece of work with many steps that does not touch the files you are changing, or to do several such pieces at once. You are told when it ends, with its answer and its changes, which reach the project only with take_worker_changes. It knows nothing of this conversation: the task has to say everything it needs. For research, use spawn_subagent.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "task": { "type": "string", "description": "What to do, the files and decisions it needs to know about, and how to tell that it is done" },
                            "name": { "type": "string", "description": "A few words for the user, e.g. 'Tests for the parser'" },
                            "agent": { "type": "string", "description": "One of the agents of the project, when there are any" },
                            "worker": { "type": "string", "description": "The id of a worker that has ended, to ask it for something else in the same copy" }
                        },
                        "required": ["task"]
                    }
                }
        }),
        json!({
                "type": "function",
                "function": {
                    "name": "take_worker_changes",
                    "description": "Puts the changes of a worker that has ended in the project, together with what has changed there since it started. Read them first. Files where both changed the same lines are left out and listed.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "worker": { "type": "string", "description": "The id of the worker, e.g. 'w1'" }
                        },
                        "required": ["worker"]
                    }
                }
        }),
        // Structured clickable user question tool
        json!({
                "type": "function",
                "function": {
                    "name": "ask_question",
                    "description": "Pauses to ask the user a structured multiple-choice question with clickable options before proceeding.",
                    "parameters": {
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
                    }
                }
        }),
    ]
}

/// Tools for the persistent artifacts (Markdown reports, diagrams, HTML widgets).
pub(super) fn artifact_tools() -> Vec<Value> {
    vec![
        // Persistent Artifacts (Markdown reports, Mermaid diagrams, interactive HTML widgets)
        json!({
                "type": "function",
                "function": {
                    "name": "write_artifact",
                    "description": "Creates or updates a rich persistent artifact in .loors/artifacts/ (Markdown .md or interactive HTML .html) and displays it to the user.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "filename": { "type": "string", "description": "e.g. 'architecture-plan.md' or 'dashboard.html'" },
                            "title": { "type": "string", "description": "Human-readable title" },
                            "content": { "type": "string", "description": "Full Markdown or standalone HTML content" }
                        },
                        "required": ["filename", "title", "content"]
                    }
                }
        }),
        json!({
                "type": "function",
                "function": {
                    "name": "list_artifacts",
                    "description": "Lists saved artifacts in .loors/artifacts/.",
                    "parameters": { "type": "object", "properties": {} }
                }
        }),
    ]
}

/// Scheduled tasks and timers; only the listing is available read-only.
pub(super) fn scheduling_tools(writable: bool) -> Vec<Value> {
    let mut tools = vec![
        // Scheduled tasks / timers
        json!({
                "type": "function",
                "function": {
                    "name": "list_scheduled_tasks",
                    "description": "Lists scheduled timers and recurring tasks with their status and last output.",
                    "parameters": { "type": "object", "properties": {} }
                }
        }),
    ];
    if writable {
        tools.extend([
json!({
            "type": "function",
            "function": {
                "name": "schedule_task",
                "description": "Schedules a one-shot timer or recurring shell task in the background.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "description": "Short task name" },
                        "command": { "type": "string", "description": "Shell command to run" },
                        "delay_seconds": { "type": "integer", "description": "Initial delay in seconds (default 60)" },
                        "interval_seconds": { "type": "integer", "description": "Recurring interval in seconds (0 = one-shot)" },
                        "max_runs": { "type": "integer", "description": "Max executions for recurring tasks (default 10)" }
                    },
                    "required": ["label", "command"]
                }
            }
}),
json!({
            "type": "function",
            "function": {
                "name": "cancel_scheduled_task",
                "description": "Cancels an active scheduled task by task_id.",
                "parameters": {
                    "type": "object",
                    "properties": { "task_id": { "type": "string" } },
                    "required": ["task_id"]
                }
            }
}),
json!({
            "type": "function",
            "function": {
                "name": "generate_image",
                "description": "Generates a PNG image using the configured OpenAI-compatible image provider and saves it into .loors/generated/.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string", "description": "Detailed visual prompt" },
                        "size": { "type": "string", "description": "e.g. '1024x1024' (default)" },
                        "model": { "type": "string", "description": "Optional model override (default 'gpt-image-1')" }
                    },
                    "required": ["prompt"]
                }
            }
}),
        ]);
    }
    tools
}

/// Background process tools; only the status check is available read-only.
pub(super) fn background_task_tools(writable: bool) -> Vec<Value> {
    let mut tools = vec![
        // Background process tools
        json!({
                "type": "function",
                "function": {
                    "name": "bg_task_status",
                    "description": "Lists background tasks or reads the status and recent output lines of a specific background task.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "task_id": { "type": "string", "description": "Optional task_id returned by run_bg_cmd. Omit to list all tasks." },
                            "tail_lines": { "type": "integer", "description": "How many recent log lines to return (default 40)" }
                        }
                    }
                }
        }),
    ];
    if writable {
        tools.extend([
json!({
            "type": "function",
            "function": {
                "name": "run_bg_cmd",
                "description": "Starts a shell command in the background (dev server, build, watcher, waiting for CI) without blocking and returns a task_id. When it exits you are told automatically with its exit code and last lines, even if your turn has ended: do not poll or sleep waiting for it. To wait for a condition, run a command that exits once it is met. A task is stopped after 6 hours.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command to run in the background" }
                    },
                    "required": ["command"]
                }
            }
}),
json!({
            "type": "function",
            "function": {
                "name": "kill_bg_task",
                "description": "Stops a running background task started with run_bg_cmd.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "The task_id to terminate" }
                    },
                    "required": ["task_id"]
                }
            }
}),
        ]);
    }
    tools
}
