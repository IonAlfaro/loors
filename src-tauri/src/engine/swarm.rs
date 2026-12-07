use super::executor::reserve_run_llm_call;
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

mod node;
mod turn;
pub use node::run_swarm_node;
use turn::run_single_swarm_agent_turn;

/// Shape a worker's deliverable file must have (checked when it writes the file).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFormat {
    #[serde(default)]
    pub min_lines: usize,
    #[serde(default)]
    pub max_lines: usize,
    #[serde(default)]
    pub max_first_line_chars: usize,
    #[serde(default)]
    pub max_line_chars: usize,
}

/// Why `text` does not fit `fmt`, or None when it does. Mirrors how the file is later read:
/// the text is trimmed, split into lines, and no line may be empty.
pub fn validate_file_format(text: &str, fmt: &FileFormat) -> Option<String> {
    let lines: Vec<&str> = text.trim().lines().collect();
    if fmt.min_lines > 0 && lines.len() < fmt.min_lines {
        return Some(format!(
            "has {} line(s) and needs at least {}",
            lines.len(),
            fmt.min_lines
        ));
    }
    if fmt.max_lines > 0 && lines.len() > fmt.max_lines {
        return Some(format!(
            "has {} lines and the maximum is {}",
            lines.len(),
            fmt.max_lines
        ));
    }
    for (i, line) in lines.iter().enumerate() {
        let n = line.trim().chars().count();
        let limit = if i == 0 {
            fmt.max_first_line_chars
        } else {
            fmt.max_line_chars
        };
        if n == 0 {
            return Some(format!(
                "line {} is empty (do not leave blank lines)",
                i + 1
            ));
        }
        if limit > 0 && n > limit {
            return Some(format!(
                "line {} has {n} characters and the maximum is {limit}",
                i + 1
            ));
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmWorkerSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub model_path: String,
    #[serde(default = "default_worker_tools")]
    pub tools: Vec<String>,
    #[serde(default)]
    pub max_steps: usize,
    #[serde(default)]
    pub use_worktree: Option<bool>,
    /// Objective shown to this worker instead of the swarm-wide one, so it only
    /// receives the slice of context it needs.
    #[serde(default)]
    pub objective: String,
    /// Files this worker must have written before it may report them on the board.
    #[serde(default)]
    pub required_files: Vec<String>,
    /// Format `required_files` must follow; checked on write and before reporting them.
    #[serde(default)]
    pub required_file_format: Option<FileFormat>,
}

#[derive(Debug, Clone)]
pub struct SwarmConfig {
    pub planning_mode: String,
    pub objective: String,
    pub coordinator_prompt: String,
    pub max_rounds: usize,
    pub max_concurrency: usize,
    pub use_worktrees: bool,
    /// When false, workers may only address the coordinator (no worker-to-worker mentions).
    pub peer_messaging: bool,
    /// When true, round 1 skips the coordinator's turn and starts every worker with its fixed task,
    /// so the model cannot rewrite the assignment.
    pub auto_start: bool,
    /// When true, the swarm succeeds if at least one desk delivered; desks that could not
    /// deliver a valid file drop out instead of failing the whole run.
    pub partial_ok: bool,
    pub workers: Vec<SwarmWorkerSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmBoardEntry {
    pub seq: u64,
    pub from: String,
    pub mentions: Vec<String>,
    pub content: String,
    pub timestamp: String,
}

pub struct SwarmBoard {
    entries: Mutex<Vec<SwarmBoardEntry>>,
    finished_summary: Mutex<Option<String>>,
    board_file: Option<PathBuf>,
}

impl SwarmBoard {
    pub fn new(workspace: &str, run_id: &str) -> Self {
        let safe_run: String = run_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = Path::new(workspace)
            .join(".loors")
            .join("swarms")
            .join(safe_run);
        let board_file = if fs::create_dir_all(&dir).is_ok() {
            Some(dir.join("board.jsonl"))
        } else {
            None
        };
        Self {
            entries: Mutex::new(Vec::new()),
            finished_summary: Mutex::new(None),
            board_file,
        }
    }

    pub fn post(&self, from: &str, mentions: Vec<String>, content: &str) -> SwarmBoardEntry {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = (guard.len() as u64) + 1;
        let ts = now_hhmmss();
        let entry = SwarmBoardEntry {
            seq,
            from: from.to_string(),
            mentions,
            content: content.to_string(),
            timestamp: ts,
        };
        guard.push(entry.clone());
        if let Some(ref path) = self.board_file {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                if let Ok(line) = serde_json::to_string(&entry) {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
        entry
    }

    pub fn read_since(&self, since_seq: u64) -> Vec<SwarmBoardEntry> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect()
    }

    /// Board entries a worker should see: only those addressed to it.
    pub fn read_since_for(&self, since_seq: u64, agent_id: &str) -> Vec<SwarmBoardEntry> {
        self.read_since(since_seq)
            .into_iter()
            .filter(|e| e.mentions.iter().any(|m| m == agent_id))
            .collect()
    }

    /// URLs reported by more than one worker, so the coordinator can keep two desks
    /// from publishing the same story.
    pub fn duplicate_url_report(&self) -> Option<String> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut by_url: Vec<(String, Vec<String>)> = Vec::new();
        for e in guard.iter().filter(|e| e.from != "coordinator") {
            for url in extract_urls(&e.content) {
                match by_url.iter_mut().find(|(u, _)| *u == url) {
                    Some((_, authors)) => {
                        if !authors.contains(&e.from) {
                            authors.push(e.from.clone());
                        }
                    }
                    None => by_url.push((url, vec![e.from.clone()])),
                }
            }
        }
        let lines: Vec<String> = by_url
            .into_iter()
            .filter(|(_, authors)| authors.len() > 1)
            .map(|(url, authors)| {
                let who = authors
                    .iter()
                    .map(|a| format!("@{a}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("- {url} → {who}")
            })
            .collect();
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    /// True when every id in `ids` has posted at least one report that is not a failure.
    pub fn all_delivered(&self, ids: &[String]) -> bool {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !ids.is_empty()
            && ids.iter().all(|id| {
                guard
                    .iter()
                    .any(|e| &e.from == id && !e.content.starts_with("[FAILED]"))
            })
    }

    pub fn latest_seq(&self) -> u64 {
        self.entries
            .lock()
            .map(|g| g.last().map(|e| e.seq).unwrap_or(0))
            .unwrap_or(0)
    }

    pub fn set_finished(&self, summary: String) {
        if let Ok(mut g) = self.finished_summary.lock() {
            *g = Some(summary);
        }
    }

    pub fn finished_summary(&self) -> Option<String> {
        self.finished_summary.lock().ok().and_then(|g| g.clone())
    }

    pub fn format_transcript(&self, max_entries: usize) -> String {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = guard.len().saturating_sub(max_entries);
        guard[start..]
            .iter()
            .map(|e| {
                let to_str = if e.mentions.is_empty() {
                    String::new()
                } else {
                    format!(
                        " -> {}",
                        e.mentions
                            .iter()
                            .map(|m| format!("@{m}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                };
                format!(
                    "[#{} {} | @{}{}] {}",
                    e.seq, e.timestamp, e.from, to_str, e.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Keeps the conversation under `budget_chars` by cutting the oldest tool results first
/// (the newest one is cut last), so a long research turn cannot overflow the context window.
fn compact_tool_history(messages: &mut [ChatMessage], budget_chars: usize) {
    const KEEP: usize = 500;
    let total = |m: &[ChatMessage]| -> usize {
        m.iter()
            .map(|x| x.content.as_deref().map_or(0, str::len))
            .sum()
    };
    let tool_idx: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "tool")
        .map(|(i, _)| i)
        .collect();
    for (pos, &i) in tool_idx.iter().enumerate() {
        if total(messages) <= budget_chars {
            return;
        }
        let keep = if pos + 1 == tool_idx.len() {
            KEEP * 3
        } else {
            KEEP
        };
        if let Some(text) = messages[i].content.as_mut() {
            if text.len() > keep {
                let end = text.floor_char_boundary(keep);
                text.truncate(end);
                text.push_str("\n... [recortado para caber en el contexto]");
            }
        }
    }
}

/// Normalised http(s) URLs found in `text` (query, fragment and trailing slash dropped).
fn extract_urls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | '|')
    }) {
        if !(token.starts_with("http://") || token.starts_with("https://")) {
            continue;
        }
        let trimmed = token.trim_end_matches(['.', ',', ';', ':', '*', '!', '?']);
        let base = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        let norm = base.trim_end_matches('/').to_lowercase();
        if norm.len() > 12 && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

/// Problems with the files in `required` that the worker names in `message`: missing,
/// empty, or not following `fmt`. Empty when everything it cites is in order.
fn unfit_claimed_files(
    workspace: &str,
    required: &[String],
    fmt: Option<&FileFormat>,
    message: &str,
) -> Vec<String> {
    let lowered = message.to_lowercase();
    required
        .iter()
        .filter_map(|rel| {
            let path = Path::new(rel.as_str());
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(rel.as_str())
                .to_string();
            if !lowered.contains(&name.to_lowercase()) {
                return None;
            }
            let full = if path.is_absolute() {
                path.to_path_buf()
            } else {
                Path::new(workspace).join(path)
            };
            match fs::read_to_string(&full) {
                Err(_) => Some(format!("{name} does not exist")),
                Ok(t) if t.trim().is_empty() => Some(format!("{name} is empty")),
                Ok(t) => fmt
                    .and_then(|f| validate_file_format(&t, f))
                    .map(|why| format!("{name}: {why}")),
            }
        })
        .collect()
}

fn now_hhmmss() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let h = (secs / 3600) % 24;
    let m = (secs / 60) % 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn compute_hardware_concurrency(
    hw: &HardwareProfile,
    model_path: &str,
    use_worktrees: bool,
) -> (usize, String) {
    let is_cloud = crate::inference::cloud::is_cloud_model(model_path);
    let cores = hw.cpu_cores.max(2);
    let total_ram_mb = hw.total_ram_mb.max(4096);
    let max_vram_mb = hw.gpus.iter().filter_map(|g| g.vram_mb).max().unwrap_or(0);

    if is_cloud {
        let cap = if use_worktrees { 6 } else { 12 };
        let slots = (cores / 2).clamp(4, cap);
        let note = format!(
            "Cloud API · {} CPU cores · {} GB RAM => automatic parallel pool of {} slots{}",
            cores,
            total_ram_mb / 1024,
            slots,
            if use_worktrees { " (worktrees)" } else { "" }
        );
        return (slots, note);
    }

    let model_mb = crate::models::gguf_weight_bytes(Path::new(model_path))
        .map(|bytes| bytes.div_ceil(1024 * 1024));
    // A missing model or incomplete shard set must not be treated as zero memory.
    let Some(model_mb) = model_mb else {
        return (
            1,
            "Local GGUF size unknown or incomplete; using one I/O slot".into(),
        );
    };
    let free_ram_mb = total_ram_mb
        .saturating_sub(model_mb.saturating_add(4096))
        .min(hw.available_ram_mb.unwrap_or(total_ram_mb));
    let ram_slots = ((free_ram_mb / 1536) as usize).max(1);
    let cpu_slots = (cores / 4).max(2);
    let cap = if use_worktrees { 3 } else { 4 };
    let slots = cpu_slots.min(ram_slots).clamp(1, cap);
    let vram_note = if max_vram_mb > 0 {
        format!(" · {} GB VRAM", max_vram_mb / 1024)
    } else {
        String::new()
    };
    let note = format!(
        "Local GGUF ({} MB) · {} CPU cores · {} GB RAM{} => serialized GPU + {} parallel I/O slots{}",
        model_mb,
        cores,
        total_ram_mb / 1024,
        vram_note,
        slots,
        if use_worktrees { " (worktrees)" } else { "" }
    );
    (slots, note)
}

fn default_worker_tools() -> Vec<String> {
    vec![
        "list_files".into(),
        "grep_search".into(),
        "read_file".into(),
    ]
}

fn sanitize_worker_spec(mut w: SwarmWorkerSpec, fallback_idx: usize) -> SwarmWorkerSpec {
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

async fn run_git_cmd(workspace: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    run_git_with_index(workspace, args, None).await
}

async fn run_git_with_index(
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

async fn create_worker_checkout(workspace: &str) -> Result<(PathBuf, String), String> {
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

async fn integrate_worker_checkout(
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

#[cfg(test)]
mod tests;
