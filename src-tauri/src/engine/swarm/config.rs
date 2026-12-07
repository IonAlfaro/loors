#![allow(unused_imports)]

use super::super::executor::reserve_run_llm_call;
use super::*;
use crate::engine::executor::{parse_inline_tool_calls, EventEmitter};
use crate::hardware::HardwareProfile;
#[cfg(test)]
use crate::hardware::RuntimeBackendKind;
use crate::inference::ChatMessage;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use turn::run_single_swarm_agent_turn;

pub(super) fn default_worker_tools() -> Vec<String> {
    vec![
        "list_files".into(),
        "grep_search".into(),
        "read_file".into(),
    ]
}

pub(super) fn sanitize_worker_spec(mut w: SwarmWorkerSpec, fallback_idx: usize) -> SwarmWorkerSpec {
    let clean_id: String =
        w.id.trim()
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
    w.id = if clean_id.is_empty() || clean_id == "coordinator" || clean_id == "all" {
        format!("worker-{}", fallback_idx + 1)
    } else {
        clean_id
    };
    if w.name.trim().is_empty() {
        w.name = w.id.clone();
    }
    if w.max_steps == 0 {
        w.max_steps = 8;
    }
    w
}

pub fn parse_swarm_config(
    config: &HashMap<String, Value>,
    rendered_objective: String,
    rendered_coord_prompt: String,
) -> SwarmConfig {
    let max_rounds = config
        .get("maxRounds")
        .and_then(|v| v.as_u64())
        .map(|n| n.clamp(1, 30) as usize)
        .unwrap_or(8);
    let max_concurrency = config
        .get("maxConcurrency")
        .and_then(|v| v.as_u64())
        .map(|n| n.min(24) as usize)
        .unwrap_or(0);
    let use_worktrees = config
        .get("useWorktrees")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut workers: Vec<SwarmWorkerSpec> = config
        .get("workers")
        .and_then(|v| serde_json::from_value::<Vec<SwarmWorkerSpec>>(v.clone()).ok())
        .unwrap_or_default();

    let raw_mode = config
        .get("planningMode")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_else(|| {
            if workers.is_empty() {
                "auto".to_string()
            } else {
                "manual".to_string()
            }
        });
    let planning_mode = if raw_mode == "manual" {
        "manual".to_string()
    } else {
        "auto".to_string()
    };

    if planning_mode == "manual" && workers.is_empty() {
        workers = vec![
            SwarmWorkerSpec {
                id: "builder".into(),
                name: "Builder".into(),
                role: "Implementation Specialist".into(),
                system_prompt: "Execute assigned implementation tasks accurately and post concrete results to @coordinator.".into(),
                task: String::new(),
                model_path: String::new(),
                tools: vec![
                    "list_files".into(),
                    "grep_search".into(),
                    "read_file".into(),
                    "edit_file".into(),
                    "write_file".into(),
                    "run_cmd".into(),
                ],
                max_steps: 8,
                use_worktree: None,
                objective: String::new(),
                required_files: Vec::new(),
                required_file_format: None,
            },
            SwarmWorkerSpec {
                id: "reviewer".into(),
                name: "Reviewer".into(),
                role: "QA & Verification".into(),
                system_prompt: "Verify changes, run tests or fact-checks, and report pass/fail clearly to @coordinator.".into(),
                task: String::new(),
                model_path: String::new(),
                tools: vec![
                    "read_file".into(),
                    "grep_search".into(),
                    "run_cmd".into(),
                    "git_diff".into(),
                ],
                max_steps: 6,
                use_worktree: None,
                objective: String::new(),
                required_files: Vec::new(),
                required_file_format: None,
            },
        ];
    } else {
        workers = workers
            .into_iter()
            .enumerate()
            .map(|(idx, w)| sanitize_worker_spec(w, idx))
            .collect();
    }

    SwarmConfig {
        planning_mode,
        objective: rendered_objective,
        coordinator_prompt: rendered_coord_prompt,
        max_rounds,
        max_concurrency,
        use_worktrees,
        peer_messaging: config
            .get("peerMessaging")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        auto_start: config
            .get("autoStart")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        partial_ok: config
            .get("partialOk")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        workers,
    }
}

pub fn extract_mentions(
    explicit: Option<Vec<String>>,
    message: &str,
    valid_worker_ids: &[String],
) -> Vec<String> {
    let mut raw = Vec::new();
    if let Some(list) = explicit {
        for item in list {
            let cleaned = item.trim().trim_start_matches('@').to_lowercase();
            if !cleaned.is_empty() {
                raw.push(cleaned);
            }
        }
    }
    // Also parse @mentions inline from the message text
    for token in message.split_whitespace() {
        if let Some(rest) = token.strip_prefix('@') {
            let cleaned: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
                .to_lowercase();
            if !cleaned.is_empty() {
                raw.push(cleaned);
            }
        }
    }

    let valid_set: HashSet<String> = valid_worker_ids.iter().cloned().collect();
    let mut out = Vec::new();
    for m in raw {
        if m == "all" {
            for wid in valid_worker_ids {
                if !out.contains(wid) {
                    out.push(wid.clone());
                }
            }
        } else if (m == "coordinator" || valid_set.contains(&m)) && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

pub fn swarm_tool_definitions(is_coordinator: bool, allow_spawn: bool) -> Vec<Value> {
    let mut defs = vec![
        json!({
            "type": "function",
            "function": {
                "name": "swarm_post",
                "description": "Post a message on the shared Swarm board and wake up any @mentioned agents (or ['all']).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "message": {
                            "type": "string",
                            "description": "Concise update, assignment, question, or handoff note."
                        },
                        "mentions": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Agent IDs to wake up (e.g. ['backend', 'qa'] or ['all'] or ['coordinator'])."
                        }
                    },
                    "required": ["message"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "swarm_read_board",
                "description": "Read recent messages posted on the shared Swarm board.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "since_seq": {
                            "type": "integer",
                            "description": "Optional sequence number to read messages after (default 0)."
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "swarm_set_status",
                "description": "Update your live status badge in the Swarm UI.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "status": {
                            "type": "string",
                            "enum": ["working", "waiting", "blocked", "done"]
                        },
                        "summary": {
                            "type": "string",
                            "description": "Short 1-line summary of what you are doing or finished."
                        }
                    },
                    "required": ["status", "summary"]
                }
            }
        }),
    ];

    if is_coordinator {
        if allow_spawn {
            defs.push(json!({
                "type": "function",
                "function": {
                    "name": "swarm_spawn_worker",
                    "description": "Dynamically create and add a specialist worker to the Swarm roster.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "Short lowercase ID without spaces (e.g. 'auth-dev', 'task-1')." },
                            "role": { "type": "string", "description": "Short role title." },
                            "system_prompt": { "type": "string", "description": "Specialist instructions for this worker." },
                            "task": { "type": "string", "description": "Concrete task slice assigned to this worker." },
                            "tools": { "type": "array", "items": { "type": "string" }, "description": "Optional tool list (e.g. ['list_files','read_file','edit_file','run_cmd'] or ['web_search','fetch_url'])." },
                            "max_steps": { "type": "integer", "description": "Optional max tool steps (default 8)." }
                        },
                        "required": ["id", "role", "task"]
                    }
                }
            }));
            defs.push(json!({
                "type": "function",
                "function": {
                    "name": "swarm_spawn_batch",
                    "description": "Spawn multiple workers/subtasks in one single call (up to 200). They are automatically queued and executed through the hardware-aware worker pool.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "workers": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "role": { "type": "string" },
                                        "system_prompt": { "type": "string" },
                                        "task": { "type": "string" },
                                        "tools": { "type": "array", "items": { "type": "string" } },
                                        "max_steps": { "type": "integer" }
                                    },
                                    "required": ["id", "task"]
                                }
                            }
                        },
                        "required": ["workers"]
                    }
                }
            }));
        }
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "swarm_finish",
                "description": "Conclude the Swarm once the objective is met and deliver the final synthesized output to the downstream harness nodes.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "summary": {
                            "type": "string",
                            "description": "Complete synthesized final report/result for downstream nodes ({{swarm_output}})."
                        }
                    },
                    "required": ["summary"]
                }
            }
        }));
    }

    defs
}

pub struct SwarmRunResult {
    pub output: String,
    pub board_transcript: String,
    pub converged: bool,
}

#[derive(Clone)]
pub struct SwarmModelDefaults {
    pub model_path: String,
    pub context_size: Option<u32>,
    pub mmproj_path: Option<String>,
    pub temperature: f32,
    pub top_p: Option<f32>,
    pub max_tokens: Option<u32>,
    pub repeat_penalty: Option<f32>,
    /// Node-level `reasoningEffort` (off / low / medium / high); `None` keeps the model default.
    pub reasoning_effort: Option<String>,
}

pub(super) async fn run_git_cmd(workspace: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    run_git_with_index(workspace, args, None).await
}

pub(super) async fn run_git_with_index(
    workspace: &str,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(workspace).kill_on_drop(true);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().await.map_err(|e| format!("git error: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

pub(super) async fn create_worker_checkout(workspace: &str) -> Result<(PathBuf, String), String> {
    let base = run_git_cmd(workspace, &["rev-parse", "HEAD"]).await?;
    let base = String::from_utf8_lossy(&base).trim().to_owned();
    let dir = tempfile::Builder::new()
        .prefix("loors-swarm-")
        .tempdir()
        .map_err(|err| err.to_string())?;
    let index = dir.path().join("snapshot.index");
    run_git_with_index(workspace, &["read-tree", &base], Some(&index)).await?;
    run_git_with_index(
        workspace,
        &["add", "-A", "--", ".", ":(exclude).loors/swarms"],
        Some(&index),
    )
    .await?;
    let snapshot = run_git_with_index(workspace, &["write-tree"], Some(&index)).await?;
    let snapshot = String::from_utf8_lossy(&snapshot).trim().to_owned();
    let checkout = dir.keep().join("checkout");
    let checkout_path = checkout.to_string_lossy();
    let result = async {
        run_git_cmd(
            workspace,
            &["worktree", "add", "--detach", &checkout_path, &base],
        )
        .await?;
        run_git_cmd(&checkout_path, &["read-tree", "--reset", "-u", &snapshot]).await?;
        Ok::<_, String>(())
    }
    .await;
    result.map_err(|err| {
        format!(
            "Cannot create isolated worktree at {}: {err}",
            checkout.display()
        )
    })?;
    Ok((checkout, snapshot))
}

pub(super) async fn integrate_worker_checkout(
    workspace: &str,
    checkout: &Path,
    base: &str,
) -> Result<(), String> {
    let checkout_path = checkout.to_string_lossy();
    let result = async {
        run_git_cmd(&checkout_path, &["add", "-A", "--", "."]).await?;
        let patch = run_git_cmd(
            &checkout_path,
            &[
                "diff",
                "--cached",
                "--binary",
                "--no-ext-diff",
                "--no-color",
                base,
                "--",
            ],
        )
        .await?;
        let artifact_dir = checkout
            .parent()
            .expect("worker checkout has an artifact directory");
        let patch_path = artifact_dir.join("delivery.diff");
        if !patch.is_empty() {
            fs::write(&patch_path, patch).map_err(|err| err.to_string())?;
            run_git_cmd(workspace, &["apply", "--", &patch_path.to_string_lossy()]).await?;
        }
        run_git_cmd(
            workspace,
            &["worktree", "remove", "--force", &checkout_path],
        )
        .await
        .map_err(|err| format!("Delivery applied but checkout cleanup failed: {err}"))?;
        let _ = fs::remove_file(patch_path);
        let _ = fs::remove_file(artifact_dir.join("snapshot.index"));
        let _ = fs::remove_dir(artifact_dir);
        Ok::<_, String>(())
    }
    .await;
    result.map_err(|err| format!("{err}. Worktree preserved at {}", checkout.display()))
}
