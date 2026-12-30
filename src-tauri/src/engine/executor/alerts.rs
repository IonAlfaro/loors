//! Failure alerts: a `notify` node with `onFailure` is sent when its workflow fails, whatever
//! step failed, instead of being a step of the flow.

use super::notify_nodes::deliver;
use super::run_state::EventEmitter;
use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, LogStreamKind, NodeKind, NodeStatusKind,
    RunOutcomeKind, WorkflowGraph,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The same failure is not announced again within this time; the next alert says how many were.
const QUIET: Duration = Duration::from_secs(3600);

/// By workflow and failing step: when the last alert went out and how many were kept quiet.
type Sent = HashMap<(String, String), (Instant, u32)>;

static SENT: Mutex<Option<Sent>> = Mutex::new(None);

const DEFAULT_MESSAGE: &str =
    "Loors: '{{workflow_name}}' failed at '{{failed_step}}': {{error}}\nRun {{run_id}}";

pub(super) fn is_alert(node: &GraphNode) -> bool {
    node.data.kind == NodeKind::Notify && node.flag("onFailure", false)
}

/// What the run's events say about how it ended.
#[derive(Default)]
struct Ending {
    step: String,
    finished: Option<EngineEvent>,
}

/// Holds back the end of the run so the alerts and their log lines come before it.
pub(super) struct Watch {
    ending: Arc<Mutex<Ending>>,
    graph: WorkflowGraph,
    emit: EventEmitter,
}

impl Watch {
    /// The emitter the run should use, and the watch to close once it has returned. A workflow
    /// without alerts is left alone.
    pub(super) fn start(
        graph: &WorkflowGraph,
        depth: u8,
        emit: EventEmitter,
    ) -> (EventEmitter, Option<Watch>) {
        if depth != 0 || !graph.nodes.iter().any(is_alert) {
            return (emit, None);
        }
        let ending = Arc::new(Mutex::new(Ending::default()));
        let watch = Watch {
            ending: ending.clone(),
            graph: graph.clone(),
            emit: emit.clone(),
        };
        let wrapped: EventEmitter = Arc::new(move |event| {
            if let Ok(mut ending) = ending.lock() {
                match &event {
                    EngineEvent::NodeStatus {
                        node_id,
                        status: NodeStatusKind::Running,
                        ..
                    } => ending.step = node_id.clone(),
                    EngineEvent::RunFinished { .. } => {
                        ending.finished = Some(event);
                        return;
                    }
                    _ => {}
                }
            }
            emit(event);
        });
        (wrapped, Some(watch))
    }

    pub(super) async fn finish(self) {
        let (step, finished) = match self.ending.lock() {
            Ok(mut ending) => (std::mem::take(&mut ending.step), ending.finished.take()),
            Err(_) => return,
        };
        let Some(finished) = finished else { return };
        if let EngineEvent::RunFinished {
            run_id,
            outcome: RunOutcomeKind::Failed | RunOutcomeKind::Exhausted,
            summary,
            ..
        } = &finished
        {
            self.send(run_id, &step, summary).await;
        }
        (self.emit)(finished);
    }

    async fn send(&self, run_id: &str, step: &str, summary: &str) {
        let step_title = self
            .graph
            .nodes
            .iter()
            .find(|n| n.id == step)
            .map_or("the start", |n| n.data.title.as_str());
        let error: String = summary.chars().take(500).collect();
        for node in self.graph.nodes.iter().filter(|n| is_alert(n)) {
            let log = |iteration, stream, text| {
                (self.emit)(EngineEvent::NodeLog {
                    run_id: run_id.to_string(),
                    node_id: node.id.clone(),
                    node_title: node.data.title.clone(),
                    iteration,
                    stream,
                    text,
                })
            };
            // A rehearsed failure must not silence the alert of a real one.
            let repeats = if super::super::effects::rehearsing() {
                Some(0)
            } else {
                due((self.graph.name.clone(), format!("{}/{step}", node.id)))
            };
            let Some(repeats) = repeats else {
                log(
                    0,
                    LogStreamKind::System,
                    "Failure alert not repeated: one was sent for this step within the hour."
                        .into(),
                );
                continue;
            };
            let template = node.text("messageTemplate", "");
            let template = match template.trim() {
                "" | "{{agent_output}}" => DEFAULT_MESSAGE,
                custom => custom,
            };
            // Only facts about the failure: the run's data stays out of the alert.
            let mut message =
                ExecutionContext::default().render_template_with(template, |name| match name {
                    "workflow_name" => Some(self.graph.name.clone()),
                    "failed_step" => Some(step_title.to_string()),
                    "error" => Some(error.clone()),
                    "run_id" => Some(run_id.to_string()),
                    _ => None,
                });
            if repeats > 0 {
                message.push_str(&format!("\n({repeats} more failures since the last alert)"));
            }
            match super::super::effects::before(node, &mut ExecutionContext::default()) {
                Some(_) => log(
                    0,
                    LogStreamKind::System,
                    format!("[test] failure alert not sent: {message}"),
                ),
                None => deliver(node, &self.graph, message, 0, &log).await,
            }
        }
    }
}

/// `Some(failures kept quiet since the last alert)` when an alert should go out now.
fn due(key: (String, String)) -> Option<u32> {
    let mut sent = SENT.lock().ok()?;
    let sent = sent.get_or_insert_with(HashMap::new);
    match sent.get_mut(&key) {
        Some((at, quiet)) if at.elapsed() < QUIET => {
            *quiet += 1;
            None
        }
        _ => Some(
            sent.insert(key, (Instant::now(), 0))
                .map_or(0, |(_, quiet)| quiet),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_failure_is_announced_once() {
        let key = ("alert-test".to_string(), "n/s".to_string());
        assert_eq!(due(key.clone()), Some(0));
        assert_eq!(due(key.clone()), None);
        assert_eq!(due(key), None);
    }

    #[tokio::test]
    async fn a_failed_run_raises_its_alert_before_it_finishes() {
        let graph: WorkflowGraph = serde_json::from_value(serde_json::json!({
            "name": "alert-run-test",
            "nodes": [
                {"id": "in", "data": {"kind": "task_input", "title": "Input", "config": {"prompt": "x"}}},
                {"id": "if", "data": {"kind": "condition", "title": "Check", "config": {"expression": "{{node:in.total}} > 1"}}},
                {"id": "alert", "data": {"kind": "notify", "title": "Alert", "config": {"onFailure": true, "channel": "webhook"}}}
            ],
            "edges": [{"id": "e", "source": "in", "sourceHandle": "exec", "target": "if"}]
        }))
        .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let emit: EventEmitter = Arc::new(move |event| seen.lock().unwrap().push(event));
        let (wrapped, watch) = Watch::start(&graph, 0, emit);
        wrapped(EngineEvent::NodeStatus {
            run_id: "r".into(),
            node_id: "if".into(),
            status: NodeStatusKind::Running,
            iteration: 0,
            message: None,
        });
        wrapped(EngineEvent::RunFinished {
            run_id: "r".into(),
            outcome: RunOutcomeKind::Failed,
            total_iterations: 1,
            summary: "boom".into(),
        });
        watch.unwrap().finish().await;
        let events = events.lock().unwrap();
        // The webhook has no address, so the alert says it was skipped.
        assert!(matches!(&events[1], EngineEvent::NodeLog { node_id, .. } if node_id == "alert"));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::RunFinished { .. })
        ));
    }
}
