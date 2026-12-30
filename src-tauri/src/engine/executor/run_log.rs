//! The log file of a run and the checkpoints it can be resumed from.

use super::run_state::run_llm_budget_remaining;
use crate::engine::types::{EngineEvent, ExecutionContext};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub(super) fn prune_old_run_logs(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name == "latest.log" || !name.ends_with(".log") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if logs.len() <= keep {
        return;
    }
    logs.sort_by_key(|(modified, _)| *modified);
    let remove_count = logs.len().saturating_sub(keep);
    for (_, path) in logs.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

/// Opens the live log (`latest.log`) and the per-run log. A resumed run appends to its own log.
pub(super) fn open_run_log_file(
    run_id: &str,
    append: bool,
) -> Option<(std::fs::File, std::fs::File)> {
    let dir = crate::paths::loors_data_dir().join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    prune_old_run_logs(&dir, 200);
    let latest = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("latest.log"))
        .ok()?;
    let per_run = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(dir.join(format!("{run_id}.log")))
        .ok()?;
    Some((latest, per_run))
}

pub(super) fn write_event_to_log(
    log_files: &Arc<Mutex<Option<(std::fs::File, std::fs::File)>>>,
    ev: &EngineEvent,
) {
    use std::io::Write;
    let line = match ev {
        EngineEvent::RunResumed {
            run_id,
            from_node,
            step,
            ..
        } => {
            format!(
                "[RESUME] run={run_id} from={} step={step}
",
                from_node.as_deref().unwrap_or("-")
            )
        }
        EngineEvent::RunStarted {
            run_id,
            workflow_name,
        } => {
            format!("[START] run={run_id} workflow={workflow_name}\n")
        }
        EngineEvent::NodeStatus {
            node_id,
            status,
            iteration,
            message,
            ..
        } => {
            format!(
                "[STATUS #{iteration}] {node_id} => {:?}{}\n",
                status,
                message
                    .as_deref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default()
            )
        }
        EngineEvent::NodeResult { .. } => return,
        EngineEvent::NodeLog {
            node_title,
            iteration,
            stream,
            text,
            ..
        } => {
            format!("[#{iteration} | {node_title} | {:?}] {text}\n", stream)
        }
        EngineEvent::IterationChanged {
            iteration,
            max_iterations,
            ..
        } => {
            format!("[ITER] {iteration}/{max_iterations}\n")
        }
        EngineEvent::ModelState {
            loaded,
            model_name,
            context_size,
            ..
        } => {
            format!("[MODEL] loaded={loaded} name={model_name:?} ctx={context_size:?}\n")
        }
        EngineEvent::HumanGateWaiting {
            node_title,
            iteration,
            message,
            ..
        } => {
            format!("[HUMAN_GATE #{iteration}] {node_title}: {message}\n")
        }
        EngineEvent::HumanGateResolved { .. } => return,
        EngineEvent::HumanGateSla {
            node_title, stage, ..
        } => {
            format!(
                "[HUMAN_GATE_SLA] {node_title}: {stage}
"
            )
        }
        EngineEvent::SwarmAgentStatus {
            agent_id,
            status,
            summary,
            ..
        } => {
            format!("[SWARM_STATUS @{agent_id}] {status} — {summary}\n")
        }
        EngineEvent::SwarmBoardMessage {
            seq,
            from,
            mentions,
            content,
            ..
        } => {
            let to = if mentions.is_empty() {
                String::new()
            } else {
                format!(
                    " -> {}",
                    mentions
                        .iter()
                        .map(|m| format!("@{m}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            };
            format!("[SWARM_BOARD #{seq} @{from}{to}] {content}\n")
        }
        EngineEvent::RunFinished {
            outcome,
            total_iterations,
            summary,
            ..
        } => {
            format!(
                "[FINISH] {:?} iters={total_iterations} — {summary}\n",
                outcome
            )
        }
    };

    if let Ok(mut guard) = log_files.lock() {
        if let Some((ref mut latest, ref mut per_run)) = *guard {
            let _ = latest.write_all(line.as_bytes());
            let _ = latest.flush();
            let _ = per_run.write_all(line.as_bytes());
            let _ = per_run.flush();
        }
    }
}

/// Hands the run's state to the history store so the run can be resumed from this point.
/// Does nothing unless the store is active (see `runstore`).
pub(super) fn write_checkpoint(
    run_id: &str,
    graph_hash: &str,
    ctx: &ExecutionContext,
    next_node: Option<&str>,
    steps: u32,
    started: tokio::time::Instant,
) {
    let checkpoint = crate::engine::types::RunCheckpointRef {
        schema_version: crate::engine::types::CHECKPOINT_SCHEMA_VERSION,
        run_id,
        graph_hash,
        next_node,
        steps,
        elapsed_ms: started.elapsed().as_millis() as u64,
        llm_budget_remaining: run_llm_budget_remaining(),
        ctx,
    };
    if let Ok(json) = checkpoint.to_json() {
        crate::runstore::record_checkpoint(run_id, steps, next_node, json);
    }
}
