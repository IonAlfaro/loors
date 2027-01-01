//! The loop of a run: one node after another, from the start until one ends it.

use super::graph_helpers::{find_next_node, validate_graph_connections};
use super::graph_run::{
    failure_preview, initial_context, node_output_preview, remember_prompt, reroute_failure,
    save_resume_snapshot, StepReport,
};
use super::helpers::{forget_node_output, record_node_output};
use super::run_log::write_checkpoint;
use super::run_state::format_duration_ms;
use super::run_steps::{
    finish_run, keep_branch_snapshot, open_live_queue, open_run_checkpoint, pick_start_node,
    resumed_run_start, run_limit_reached, within_run_deadline,
};
use super::{run_node, GraphRun, NodeCall, NodeStepOutcome};
use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, NodeKind, NodeStatusKind, RunOutcomeKind,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// How a run ended.
struct RunEnd {
    outcome: RunOutcomeKind,
    iterations: u32,
    summary: String,
}

impl RunEnd {
    fn failed(iterations: u32, summary: String) -> Self {
        Self {
            outcome: RunOutcomeKind::Failed,
            iterations,
            summary,
        }
    }
}

/// How far a run has got.
struct Progress {
    ctx: ExecutionContext,
    /// Nodes run so far, counting those from before an interruption.
    steps: u32,
    started: tokio::time::Instant,
    deadline: Option<tokio::time::Instant>,
    /// The fingerprint its checkpoints are saved under. Only top-level runs have one: a
    /// sub-workflow or a worker runs again with its parent.
    checkpoint_hash: Option<String>,
}

impl GraphRun {
    /// Runs the graph until it ends, and announces both ends of the run.
    pub(super) async fn run_to_the_end(self) -> RunOutcomeKind {
        let _live_guard = open_live_queue(&self.run_id, self.depth);
        self.announce_start();
        let end = self.walk().await.unwrap_or_else(|end| end);
        finish_run(
            &self.emit,
            self.run_id,
            end.outcome,
            end.iterations,
            end.summary,
        )
    }

    fn announce_start(&self) {
        let run_id = self.run_id.clone();
        let workflow_name = self.graph.name.clone();
        (self.emit)(match &self.checkpoint {
            Some(cp) => EngineEvent::RunResumed {
                run_id,
                workflow_name,
                from_node: cp.next_node.clone(),
                step: cp.steps,
            },
            None => EngineEvent::RunStarted {
                run_id,
                workflow_name,
            },
        });
    }

    /// Goes from node to node. `Err` is a run that something ended before its last node.
    async fn walk(&self) -> Result<RunEnd, RunEnd> {
        let node_map: HashMap<String, &GraphNode> =
            self.graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
        validate_graph_connections(&self.graph, &node_map).map_err(|e| RunEnd::failed(0, e))?;
        let (start, mut progress) = self.prepare(&node_map)?;

        let mut current = Some(start);
        while let Some(node_id) = current {
            current = self.step(&node_id, &node_map, &mut progress).await?;
        }
        let iterations = progress.ctx.iteration;
        Ok(RunEnd {
            outcome: RunOutcomeKind::Completed,
            iterations,
            summary: format!("Flow finished in {iterations} iteration(s)."),
        })
    }

    /// The first node, and the state the run starts or goes on from.
    fn prepare(
        &self,
        node_map: &HashMap<String, &GraphNode>,
    ) -> Result<(String, Progress), RunEnd> {
        let checkpoint = self.checkpoint.as_ref();
        let (requested_start, start) = pick_start_node(
            &self.graph,
            node_map,
            self.start_node_id.as_deref(),
            checkpoint,
        )
        .map_err(|e| RunEnd::failed(0, e))?;
        let ctx = initial_context(
            &self.graph,
            checkpoint,
            requested_start,
            self.resume_slot.as_ref(),
        )
        .map_err(|(iterations, summary)| RunEnd::failed(iterations, summary))?;

        // A resumed run keeps counting the time it had already used, so a restart does not reset
        // `maxRunSeconds`.
        let started = resumed_run_start(checkpoint);
        let deadline = (ctx.max_run_secs > 0)
            .then(|| started.checked_add(Duration::from_secs(ctx.max_run_secs)))
            .flatten();
        let steps = checkpoint.map_or(0, |cp| cp.steps);
        let checkpoint_hash = (self.depth == 0)
            .then(|| {
                open_run_checkpoint(&self.graph, &self.run_id, &ctx, &start.id, steps, started)
            })
            .flatten();
        Ok((
            start.id.clone(),
            Progress {
                ctx,
                steps,
                started,
                deadline,
                checkpoint_hash,
            },
        ))
    }

    /// Runs one node and says which one is next, if any.
    async fn step(
        &self,
        node_id: &str,
        node_map: &HashMap<String, &GraphNode>,
        progress: &mut Progress,
    ) -> Result<Option<String>, RunEnd> {
        self.check_may_go_on(progress)?;
        let step_iteration = progress.ctx.iteration;
        let Some(node) = node_map.get(node_id).copied() else {
            return Err(RunEnd::failed(
                step_iteration,
                format!("Node not found: {node_id}"),
            ));
        };

        (self.emit)(EngineEvent::NodeStatus {
            run_id: self.run_id.clone(),
            node_id: node.id.clone(),
            status: NodeStatusKind::Running,
            iteration: step_iteration,
            message: None,
        });
        crate::runstore::set_current_node(&node.id);
        if let Some(slot) = &self.resume_slot {
            remember_prompt(slot, &node.id, &progress.ctx.current_prompt);
        }

        let node_started = Instant::now();
        let call = NodeCall {
            run_id: &self.run_id,
            node,
            graph: &self.graph,
            node_map,
            backend: &self.backend,
            llama: &self.llama,
            open_gates: &self.open_gates,
            depth: self.depth,
            cancel: &self.cancel,
            emit: &self.emit,
        };
        let result = within_run_deadline(
            run_node(call, &mut progress.ctx),
            progress.deadline,
            &self.open_gates,
            &self.run_id,
            &self.emit,
        )
        .await;
        let elapsed = format_duration_ms(node_started.elapsed().as_millis());

        // A node that fails but has an `error` edge hands the failure to that branch, so one bad
        // item in a loop does not end the whole run. A spent budget and a cancellation still do.
        let finished = matches!(result, NodeStepOutcome::Finish(..));
        let result = reroute_failure(result, &self.graph, node, &mut progress.ctx);

        let report = StepReport {
            emit: &self.emit,
            run_id: &self.run_id,
            node,
            step_iteration,
            step: progress.steps,
        };
        match result {
            NodeStepOutcome::Continue(port) => {
                Ok(self.go_on(progress, &report, &port, finished, elapsed))
            }
            NodeStepOutcome::Finish(outcome, summary) => {
                let ctx = &progress.ctx;
                if self.depth == 0
                    && node.data.kind == NodeKind::Output
                    && matches!(outcome, RunOutcomeKind::Completed)
                {
                    if let Some(binding) = node
                        .setting("miniAppOutput")
                        .filter(|value| !value.is_null())
                    {
                        if let Err(error) = publish_interface_value(binding, ctx, &report).await {
                            let summary =
                                format!("Could not publish the workflow app output: {error}");
                            report.finished(ctx, &RunOutcomeKind::Failed, &summary);
                            return Err(RunEnd::failed(ctx.iteration, summary));
                        }
                    }
                }
                // An attempt of a parallel branch that stops here (a verifier that said `fail` with
                // no port wired, say) still tells its parent what it had, notably the verdict and
                // the score.
                if self.depth > 0 && !matches!(outcome, RunOutcomeKind::Cancelled) {
                    keep_branch_snapshot(self.resume_slot.as_ref(), ctx);
                }
                report.finished(ctx, &outcome, &summary);
                Err(RunEnd {
                    outcome,
                    iterations: ctx.iteration,
                    summary,
                })
            }
        }
    }

    /// Counts one more step, unless the person stopped the run or it has used all it may.
    fn check_may_go_on(&self, progress: &mut Progress) -> Result<(), RunEnd> {
        let iterations = progress.ctx.iteration;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(RunEnd {
                outcome: RunOutcomeKind::Cancelled,
                iterations,
                summary: "Run stopped by the user.".to_string(),
            });
        }
        progress.steps += 1;
        match run_limit_reached(progress.ctx.max_run_secs, progress.started, progress.steps) {
            Some((outcome, summary)) => Err(RunEnd {
                outcome,
                iterations,
                summary,
            }),
            None => Ok(()),
        }
    }

    /// Records what the node left, saves the state and follows the edge of `port`.
    fn go_on(
        &self,
        progress: &mut Progress,
        report: &StepReport<'_>,
        port: &str,
        failed: bool,
        elapsed: String,
    ) -> Option<String> {
        let node = report.node;
        let ctx = &mut progress.ctx;
        let (status, preview) = if failed {
            forget_node_output(ctx, node);
            (NodeStatusKind::Error, failure_preview(ctx))
        } else {
            record_node_output(ctx, node);
            (
                NodeStatusKind::Success,
                node_output_preview(ctx, node, port),
            )
        };
        report.continued(status, ctx, port, preview, elapsed);

        if !self.cancel.load(Ordering::SeqCst) {
            if self.depth > 0 {
                keep_branch_snapshot(self.resume_slot.as_ref(), ctx);
            } else if let Some(slot) = &self.resume_slot {
                save_resume_snapshot(slot, ctx);
            }
        }
        let next = find_next_node(&self.graph.edges, &node.id, port);
        if let Some(hash) = &progress.checkpoint_hash {
            write_checkpoint(
                &self.run_id,
                hash,
                ctx,
                next.as_deref(),
                progress.steps,
                progress.started,
            );
        }
        next
    }
}

async fn publish_interface_value(
    binding: &serde_json::Value,
    ctx: &ExecutionContext,
    report: &StepReport<'_>,
) -> Result<(), String> {
    let field = |key| {
        binding
            .get(key)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("Missing workflow app output field '{key}'."))
    };
    let text = ctx.render_template(field("template")?);
    let value = match field("format")? {
        "text" => serde_json::Value::String(text),
        "json" => serde_json::from_str(&text)
            .map_err(|error| format!("The output is not valid JSON: {error}"))?,
        _ => return Err("Choose text or JSON for the workflow app output.".into()),
    };
    crate::runstore::publish_miniapp_output(
        field("appId")?.into(),
        field("port")?.into(),
        report.run_id.into(),
        report.node.id.clone(),
        report.step,
        value,
    )
    .await
}
