//! The `git_checkpoint` node: saves the state of a repository, or goes back to it.

use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::parsing::validate_json_output;
use crate::engine::executor::workspace::{capture_git_diff, try_git};
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use std::collections::HashMap;
use std::path::Path;

pub(in crate::engine::executor) async fn run_git_checkpoint_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let mode = node.text("mode", "diff");
    let iter = ctx.iteration;
    let node_ws = effective_workspace(graph, node_map, node, ctx);

    match mode.as_str() {
        "delivery_branch" => {
            let plan =
                validate_json_output(&ctx.last.agent_output, "object", &[]).and_then(|json| {
                    serde_json::from_str::<crate::engine::delivery::DeliveryPlan>(&json)
                        .map_err(|err| format!("Missing data to create the branch: {err}"))
                });
            let plan = match plan {
                Ok(plan) => plan,
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
            };
            let remote = node.text("remote", "origin");
            match crate::engine::delivery::prepare(Path::new(&node_ws), plan, remote.trim()).await {
                Ok(delivery) => {
                    ctx.workspace = delivery.workspace.to_string_lossy().into_owned();
                    ctx.node_outputs.insert(
                        node.id.clone(),
                        serde_json::to_string(&delivery).expect("UTF-8 delivery workspace"),
                    );
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Branch {} created in {}", delivery.branch, ctx.workspace),
                    );
                }
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
            }
        }
        "delivery_publish" => {
            let branch_node = node.text("branchNodeId", "");
            let delivery = ctx.node_outputs.get(&branch_node).and_then(|value| {
                serde_json::from_str::<crate::engine::delivery::DeliveryBranch>(value).ok()
            });
            let Some(delivery) = delivery else {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "The delivery branch's worktree is missing.".to_string(),
                );
            };
            match crate::engine::delivery::publish(&delivery).await {
                Ok(summary) => {
                    log(iter, LogStreamKind::System, summary.clone());
                    ctx.node_outputs.insert(node.id.clone(), summary);
                }
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
            }
        }
        "rollback" => {
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Git Rollback: restoring uncommitted changes in '{}'...",
                    node_ws
                ),
            );
            // Going on as if the files were back would let the next steps build on the bad ones.
            if let Err(err) = try_git(&node_ws, &["checkout", "--", "."]).await {
                let msg = format!("Git Rollback: the changes could not be undone: {err}");
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.last.git_diff = capture_git_diff(&node_ws).await;
        }
        "snapshot" => {
            let hash = match try_git(&node_ws, &["stash", "create"]).await {
                Ok(hash) => hash,
                Err(err) => {
                    return NodeStepOutcome::Finish(
                        RunOutcomeKind::Failed,
                        format!("Git Snapshot: the changes could not be saved: {err}"),
                    )
                }
            };
            let diff = capture_git_diff(&node_ws).await;
            ctx.last.git_diff = diff;
            let label = if hash.trim().is_empty() {
                "clean working tree (no changes)".to_string()
            } else {
                format!("snapshot {}", hash.trim())
            };
            log(
                iter,
                LogStreamKind::System,
                format!("Git Snapshot: {label}"),
            );
        }
        _ => {
            let diff = capture_git_diff(&node_ws).await;
            let lines = diff.lines().count();
            ctx.last.git_diff = diff;
            log(
                iter,
                LogStreamKind::System,
                format!("Git Diff captured ({lines} lines) available in {{{{git_diff}}}}."),
            );
        }
    }
    NodeStepOutcome::Continue("exec".to_string())
}
