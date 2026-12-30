//! Resuming interrupted runs from their last checkpoint.
//!
//! A run is *interrupted* when the process that owned it disappeared (crash, kill, restart).
//! Its last checkpoint holds the full run state and names the node to continue from, and the
//! history database keeps the exact graph the run started with.
//!
//! Continuing repeats that node, because the engine cannot know how far it got. That is harmless
//! for a read or a model call and harmful for sending an email twice, so nodes are classified
//! ([`repeat_safety`]) and a [`ResumePolicy`] decides what is continued without asking:
//!
//! - `safe` (default for services): only when the node to repeat has no external side effect.
//! - `all`: any node (at-least-once). Use it only when the repeated effect is acceptable.
//! - `off`: never automatically.
//!
//! A run that is not resumed stays `interrupted`, with the reason in its summary, and can be
//! continued by a person (`resume_run` RPC).

use crate::engine::types::NodeKind;
use std::sync::Arc;

use serde_json::Value;

use super::executor::{graph_fingerprint, EngineManager};
use super::types::{EngineEvent, GraphNode, RunCheckpoint, RunOutcomeKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::runstore::RunStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePolicy {
    Off,
    Safe,
    All,
}

impl ResumePolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "no" => Ok(Self::Off),
            "" | "safe" => Ok(Self::Safe),
            "all" | "always" => Ok(Self::All),
            other => Err(format!(
                "Invalid LOORS_RESUME_RUNS '{other}' (use off, safe or all)."
            )),
        }
    }

    /// Reads `LOORS_RESUME_RUNS`; an invalid value disables automatic resuming.
    pub fn from_env() -> Self {
        match std::env::var("LOORS_RESUME_RUNS") {
            Ok(raw) => Self::parse(&raw).unwrap_or_else(|err| {
                eprintln!("{err} Interrupted runs will not be resumed automatically.");
                Self::Off
            }),
            Err(_) => Self::Safe,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatSafety {
    Repeatable,
    /// Repeating the node could duplicate an external effect; the text says why.
    Unsafe(String),
}

fn cfg_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim()
        .to_string()
}

/// Whether running `node` a second time is free of external side effects.
///
/// `resumeSafe: true|false` in a node's configuration overrides the classification.
/// Unknown node kinds are treated as unsafe.
pub fn repeat_safety(node: &GraphNode) -> RepeatSafety {
    if let Some(forced) = node.data.config.get("resumeSafe").and_then(Value::as_bool) {
        return if forced {
            RepeatSafety::Repeatable
        } else {
            RepeatSafety::Unsafe(format!(
                "node '{}' is marked resumeSafe=false",
                node.data.title
            ))
        };
    }
    let kind = &node.data.kind;
    let Some(spec) = super::workflow_contract::node(kind.as_str()) else {
        return RepeatSafety::Unsafe(format!(
            "unknown node kind '{kind}' (node '{}')",
            node.data.title
        ));
    };
    let unsafe_because =
        |why: &str| RepeatSafety::Unsafe(format!("{why} (node '{}')", node.data.title));
    match spec.get("resumePolicy").and_then(Value::as_str) {
        Some("repeatable") => return RepeatSafety::Repeatable,
        Some("unsafe") => {
            let reason = spec
                .get("resumeReason")
                .and_then(Value::as_str)
                .unwrap_or("this node may have side effects");
            return unsafe_because(reason);
        }
        Some("conditional") => {}
        _ => {
            return unsafe_because("the workflow contract has no valid resume policy for this node")
        }
    }
    match kind {
        NodeKind::ReadDocument if super::document_nodes::renders_pages(node) => {
            unsafe_because("rendering pages writes files")
        }
        NodeKind::ReadDocument => RepeatSafety::Repeatable,
        NodeKind::MemoryFile => match cfg_str(node, "mode", "read").as_str() {
            "append" => unsafe_because("appending to a file twice duplicates the text"),
            _ => RepeatSafety::Repeatable,
        },
        NodeKind::GitCheckpoint => match cfg_str(node, "mode", "diff").as_str() {
            "diff" => RepeatSafety::Repeatable,
            _ => unsafe_because("it creates commits or branches"),
        },
        NodeKind::HttpRequest => match cfg_str(node, "method", "GET").to_ascii_uppercase().as_str()
        {
            "GET" | "HEAD" | "OPTIONS" => RepeatSafety::Repeatable,
            method => unsafe_because(&format!("a {method} request may be applied twice")),
        },
        NodeKind::Database => match cfg_str(node, "mode", "read").to_ascii_lowercase().as_str() {
            "write" => unsafe_because("a database write may be applied twice"),
            _ => RepeatSafety::Repeatable,
        },
        NodeKind::Email => unsafe_because("an email could be sent or collected twice"),
        NodeKind::Notify => unsafe_because("a notification could be sent twice"),
        NodeKind::Shell => unsafe_because("a shell command may have side effects"),
        // Entries with a key are updated in place; one without a key is a new entry every time.
        NodeKind::ResearchState => {
            if cfg_str(node, "op", "record") == "record"
                && cfg_str(node, "key", "").trim().is_empty()
            {
                unsafe_because("an entry without a key would be written twice")
            } else {
                RepeatSafety::Repeatable
            }
        }
        NodeKind::Verifier => match cfg_str(node, "runner", "command").as_str() {
            // Only reads files and public pages (or records the first baseline, which is kept once written).
            "citation" | "none" => RepeatSafety::Repeatable,
            _ => unsafe_because("its checking command may have side effects"),
        },
        _ => unsafe_because("a conditional resume policy was declared without an implementation"),
    }
}

/// Everything needed to continue one run.
#[derive(Debug)]
pub struct ResumePlan {
    pub run_id: String,
    pub graph: WorkflowGraph,
    pub checkpoint: RunCheckpoint,
}

/// Loads and checks what is needed to resume `run_id`, or says why it cannot be done under `policy`.
pub fn plan(store: &RunStore, run_id: &str, policy: ResumePolicy) -> Result<ResumePlan, String> {
    if policy == ResumePolicy::Off {
        return Err("Automatic resuming is off (LOORS_RESUME_RUNS=off).".into());
    }
    let checkpoint = store
        .latest_checkpoint(run_id)?
        .ok_or_else(|| "The run has no checkpoint.".to_string())?;
    let Some(next) = checkpoint.next_node.clone() else {
        return Err("The checkpoint has no node left to run.".into());
    };
    let (stored_hash, graph_json) = store
        .run_graph(run_id)?
        .ok_or_else(|| "The graph the run started with was not stored.".to_string())?;
    let graph: WorkflowGraph = serde_json::from_str(&graph_json)
        .map_err(|e| format!("The stored graph is unreadable: {e}"))?;
    let actual = hex::encode(graph_fingerprint(&graph)?);
    if actual != stored_hash || actual != checkpoint.graph_hash {
        return Err(
            "The stored graph does not match the checkpoint (the data is inconsistent).".into(),
        );
    }
    let node = graph.nodes.iter().find(|n| n.id == next).ok_or_else(|| {
        format!("The checkpoint points at node '{next}', which is not in the graph.")
    })?;
    if policy == ResumePolicy::Safe {
        if let RepeatSafety::Unsafe(why) = repeat_safety(node) {
            return Err(format!("Needs a person to decide: continuing would repeat a node that is not safe to repeat — {why}."));
        }
    }
    Ok(ResumePlan {
        run_id: run_id.to_string(),
        graph,
        checkpoint,
    })
}

/// What happened to one interrupted run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeReport {
    Started { run_id: String },
    Skipped { run_id: String, reason: String },
}

/// Receives the events of resumed runs together with the tab they run in.
pub type ResumeSink = Arc<dyn Fn(&str, EngineEvent) + Send + Sync>;

/// Resume one run: check it, claim it so no other process does, and start it. `manual` means a
/// person asked for it, which also allows replaying a run that failed, was exhausted or cancelled
/// (from the node where it stopped).
pub fn resume_run(
    store: &RunStore,
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    run_id: &str,
    policy: ResumePolicy,
    sink: &ResumeSink,
    manual: bool,
) -> ResumeReport {
    let skipped = |reason: String| ResumeReport::Skipped {
        run_id: run_id.to_string(),
        reason,
    };
    let plan = match plan(store, run_id, policy) {
        Ok(plan) => plan,
        Err(reason) => {
            let _ = store.note_not_resumed(run_id, &reason);
            return skipped(reason);
        }
    };
    match store.claim_for_resume(run_id, manual) {
        Ok(true) => {}
        Ok(false) => return skipped("Another process already took this run.".into()),
        Err(err) => return skipped(err),
    }
    let tab = format!("resume:{run_id}");
    let tab_for_events = tab.clone();
    let sink = sink.clone();
    let started = engine.resume_run_in_tab(
        Some(tab),
        plan.run_id.clone(),
        plan.graph,
        backend,
        plan.checkpoint,
        move |ev| sink(&tab_for_events, ev),
    );
    match started {
        Ok(_) => ResumeReport::Started {
            run_id: run_id.to_string(),
        },
        Err(err) => {
            // The run was claimed but could not start: close it instead of leaving it `running`.
            crate::runstore::record_event(&EngineEvent::RunFinished {
                run_id: run_id.to_string(),
                outcome: RunOutcomeKind::Failed,
                total_iterations: 0,
                summary: format!("Could not resume the run: {err}"),
            });
            skipped(err)
        }
    }
}

/// Resume every interrupted run that can be continued under `policy`. Call it once at startup,
/// after the run history is open (opening it is what marks orphaned runs as interrupted).
pub fn resume_interrupted(
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    policy: ResumePolicy,
    sink: &ResumeSink,
) -> Vec<ResumeReport> {
    if policy == ResumePolicy::Off {
        return Vec::new();
    }
    crate::runstore::with_current(|store| {
        let candidates = match store.resumable_runs() {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!("Could not list interrupted runs: {err}");
                return Vec::new();
            }
        };
        candidates
            .into_iter()
            .map(|row| {
                resume_run(
                    store,
                    engine,
                    backend.clone(),
                    &row.run_id,
                    policy,
                    sink,
                    false,
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests;
