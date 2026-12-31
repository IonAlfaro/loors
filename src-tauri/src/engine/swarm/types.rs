//! The members of a team, the board they write on and the files they claim.

use super::config::default_worker_tools;
use crate::engine::executor::LlmBudgetExhausted;
use crate::hardware::HardwareProfile;
use crate::inference::ChatMessage;
use crate::inference::ModelError;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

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
    pub(super) entries: Mutex<Vec<SwarmBoardEntry>>,
    pub(super) finished_summary: Mutex<Option<String>>,
    pub(super) board_file: Option<PathBuf>,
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
pub(super) fn compact_tool_history(messages: &mut [ChatMessage], budget_chars: usize) {
    const KEEP: usize = 500;
    let total = |m: &[ChatMessage]| -> usize {
        m.iter()
            .map(|x| {
                x.content.as_deref().map_or(0, str::len)
                    + x.reasoning
                        .as_ref()
                        .map_or(0, |reasoning| reasoning.bytes())
            })
            .sum()
    };
    if total(messages) <= budget_chars {
        return;
    }
    crate::agent_chat::context::drop_reasoning(messages);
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
                text.push_str("\n... [shortened to fit the context]");
            }
        }
    }
}

/// Normalised http(s) URLs found in `text` (query, fragment and trailing slash dropped).
pub(super) fn extract_urls(text: &str) -> Vec<String> {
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
pub(super) fn unfit_claimed_files(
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

pub(super) fn now_hhmmss() -> String {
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

/// Why a swarm, or one agent of it, stopped without a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmError {
    Cancelled,
    /// The run has made all the model calls it was allowed.
    BudgetExhausted,
    /// The model did not answer.
    Model(String),
    Failed(String),
}

impl std::fmt::Display for SwarmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => ModelError::Cancelled.fmt(f),
            Self::BudgetExhausted => LlmBudgetExhausted.fmt(f),
            Self::Model(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl From<String> for SwarmError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for SwarmError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

impl From<LlmBudgetExhausted> for SwarmError {
    fn from(_: LlmBudgetExhausted) -> Self {
        Self::BudgetExhausted
    }
}

impl From<ModelError> for SwarmError {
    fn from(error: ModelError) -> Self {
        match error {
            ModelError::Cancelled => Self::Cancelled,
            error => Self::Model(error.to_string()),
        }
    }
}
