//! Pieces of the run loop: where it starts, when it must stop and how it ends.

use super::run_log::write_checkpoint;
use super::run_state::{
    graph_fingerprint, live_instructions_queue, EventEmitter, LastRunSnapshot, LiveQueueGuard,
    OpenGates, ResumeSlot,
};
use super::{NodeStepOutcome, MAX_SAFETY_STEPS};
use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, NodeKind, RunCheckpoint, RunOutcomeKind,
    WorkflowGraph,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Registers the queue that live instructions to a running top-level run are put in.
pub(super) fn open_live_queue(run_id: &str, depth: u8) -> Option<LiveQueueGuard> {
    if depth != 0 {
        return None;
    }
    if let Ok(mut queues) = live_instructions_queue().lock() {
        queues.insert(run_id.to_string(), Arc::new(Mutex::new(Vec::new())));
    }
    Some(LiveQueueGuard(run_id.to_string()))
}

/// The node a run starts at, with the one that was asked for by id (if any). A resumed run
/// starts where its checkpoint says; otherwise the trigger, the task input or the first node.
pub(super) fn pick_start_node<'a>(
    graph: &'a WorkflowGraph,
    node_map: &HashMap<String, &'a GraphNode>,
    start_node_id: Option<&str>,
    checkpoint: Option<&RunCheckpoint>,
) -> Result<(Option<&'a GraphNode>, &'a GraphNode), String> {
    let requested_start = start_node_id
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|id| node_map.get(id).copied());
    if start_node_id.is_some_and(|id| !id.trim().is_empty()) && requested_start.is_none() {
        return Err("Requested start node does not exist".into());
    }
    let start_node = if let Some(cp) = checkpoint {
        cp.next_node
            .as_deref()
            .and_then(|id| node_map.get(id).copied())
    } else {
        requested_start
            .or_else(|| {
                graph
                    .nodes
                    .iter()
                    .find(|n| n.data.kind == NodeKind::Trigger)
            })
            .or_else(|| {
                graph
                    .nodes
                    .iter()
                    .find(|n| n.data.kind == NodeKind::TaskInput)
            })
            .or_else(|| graph.nodes.first())
    };
    match start_node {
        Some(start) => Ok((requested_start, start)),
        None if checkpoint.is_some() => {
            Err("The checkpoint points at a node that does not exist in the graph.".to_string())
        }
        None => Err("The graph has no nodes.".to_string()),
    }
}

/// The outcome and summary when the run has used up its time budget or its step allowance.
pub(super) fn run_limit_reached(
    max_run_secs: u64,
    run_started: tokio::time::Instant,
    safety_steps: u32,
) -> Option<(RunOutcomeKind, String)> {
    if max_run_secs > 0 && run_started.elapsed().as_secs() >= max_run_secs {
        let mins = max_run_secs / 60;
        return Some((
            RunOutcomeKind::Exhausted,
            format!("Run budget timeout reached ({mins} min)."),
        ));
    }
    (safety_steps > MAX_SAFETY_STEPS).then(|| {
        (
            RunOutcomeKind::Failed,
            format!(
                "Safety limit reached ({MAX_SAFETY_STEPS} steps). Use a Loop Guard node to control cycles."
            ),
        )
    })
}

/// An attempt of a parallel branch that stops early still tells its parent what it had,
/// notably the verdict and score.
pub(super) fn keep_branch_snapshot(slot: Option<&ResumeSlot>, ctx: &ExecutionContext) {
    if let Some(slot) = slot {
        if let Ok(mut saved) = slot.lock() {
            *saved = Some(LastRunSnapshot::from_ctx(ctx));
        }
    }
}

/// Announces the end of the run and passes the outcome through.
pub(super) fn finish_run(
    emit: &EventEmitter,
    run_id: String,
    outcome: RunOutcomeKind,
    total_iterations: u32,
    summary: String,
) -> RunOutcomeKind {
    emit(EngineEvent::RunFinished {
        run_id,
        outcome: outcome.clone(),
        total_iterations,
        summary,
    });
    outcome
}

/// When the run started, moved back by the time a resumed run had already used so a restart
/// does not reset `maxRunSeconds`.
pub(super) fn resumed_run_start(checkpoint: Option<&RunCheckpoint>) -> tokio::time::Instant {
    let now = tokio::time::Instant::now();
    checkpoint
        .and_then(|cp| now.checked_sub(std::time::Duration::from_millis(cp.elapsed_ms)))
        .unwrap_or(now)
}

/// Records the graph and a first checkpoint so the run can be resumed. Only top-level runs are
/// checkpointed: a sub-workflow or a worker re-runs with its parent.
pub(super) fn open_run_checkpoint(
    graph: &WorkflowGraph,
    run_id: &str,
    ctx: &ExecutionContext,
    start_id: &str,
    safety_steps: u32,
    run_started: tokio::time::Instant,
) -> Option<String> {
    // A test or rehearsal has no row in the history, so it keeps no checkpoint either.
    if !crate::runstore::enabled() || crate::engine::effects::rehearsing() {
        return None;
    }
    match (graph_fingerprint(graph), serde_json::to_string(graph)) {
        (Ok(hash), Ok(json)) => {
            let hash = hex::encode(hash);
            crate::runstore::record_graph(run_id, &hash, json);
            write_checkpoint(
                run_id,
                &hash,
                ctx,
                Some(start_id),
                safety_steps,
                run_started,
            );
            Some(hash)
        }
        _ => None,
    }
}

/// Runs a node step, ending it as exhausted if the run's deadline passes first. The gates it left
/// waiting are closed; those of other branches, which share `open_gates`, stay open.
pub(super) async fn within_run_deadline(
    step: impl std::future::Future<Output = NodeStepOutcome>,
    run_deadline: Option<tokio::time::Instant>,
    open_gates: &OpenGates,
    run_id: &str,
    emit: &EventEmitter,
) -> NodeStepOutcome {
    let Some(run_deadline) = run_deadline else {
        return step.await;
    };
    match tokio::time::timeout_at(run_deadline, step).await {
        Ok(result) => result,
        Err(_) => {
            // The step is gone, and with it the receiving end of its gates.
            let mut abandoned = Vec::new();
            if let Ok(mut open) = open_gates.lock() {
                open.retain(|request_id, answer| {
                    if answer.is_closed() {
                        abandoned.push(request_id.clone());
                    }
                    !answer.is_closed()
                });
            }
            for request_id in abandoned {
                // Otherwise the history would keep offering it for as long as the parent run goes on.
                crate::runstore::gate_close(&request_id, "expired");
                emit(EngineEvent::HumanGateResolved {
                    request_id,
                    run_id: run_id.to_string(),
                });
            }
            NodeStepOutcome::Finish(
                RunOutcomeKind::Exhausted,
                "Run budget timeout reached.".into(),
            )
        }
    }
}
