//! The `subgraph` node: runs another workflow as one step.

use crate::engine::executor::helpers::{concerns_the_parent, forget_node_output};
use crate::engine::executor::run_state::{EventEmitter, LastRunSnapshot, ResumeSlot};
use crate::engine::executor::{execute_graph_run, GraphRun, NodeCall, NodeStepOutcome};
use crate::engine::subflows;
use crate::engine::types::{
    ExecutionContext, LogStreamKind, NodeKind, RunOutcomeKind, WorkflowGraph,
};
use std::sync::Arc;

pub(in crate::engine::executor) async fn run_subgraph_node(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall {
        run_id,
        node,
        backend,
        llama,
        open_gates,
        depth,
        cancel,
        emit,
        ..
    } = call;
    let iter = ctx.iteration;
    if depth >= subflows::MAX_DEPTH {
        let msg = "Maximum sub-workflow depth reached (5).".to_string();
        log(iter, LogStreamKind::Stderr, msg.clone());
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
    }

    let input_tpl = node.text("inputTemplate", "{{current_prompt}}");
    let fail = |ctx: &mut ExecutionContext, msg: String| {
        log(iter, LogStreamKind::Stderr, msg.clone());
        forget_node_output(ctx, node);
        ctx.last.stderr = msg;
        NodeStepOutcome::Continue("error".to_string())
    };
    // A published workflow carries its sub-workflows; on this machine they are files.
    let loaded = subflows::embedded(node).unwrap_or_else(|| {
        let wf_path = node.text("workflowPath", "");
        if wf_path.trim().is_empty() {
            return Err("Sub-workflow has no .loors.json path configured.".into());
        }
        let raw = subflows::read(&ctx.workspace, &wf_path)
            .map_err(|e| format!("Could not read sub-workflow '{wf_path}': {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("Invalid sub-workflow JSON: {e}"))
    });
    let mut sub_graph: WorkflowGraph = match loaded {
        Ok(graph) => graph,
        Err(e) => return fail(ctx, e),
    };

    // Inject parent's rendered prompt and workspace into sub-workflow task_input
    let injected_prompt = ctx.render_template(&input_tpl);
    // A workflow made for a trigger has no task input: what it is given is the trigger's payload.
    let (entry_kind, input_setting) = if sub_graph
        .nodes
        .iter()
        .any(|n| n.data.kind == NodeKind::TaskInput)
    {
        (NodeKind::TaskInput, "prompt")
    } else {
        (NodeKind::Trigger, "payloadTemplate")
    };
    if let Some(sub_in) = sub_graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == entry_kind)
    {
        sub_in.data.config.insert(
            input_setting.to_string(),
            serde_json::Value::String(injected_prompt),
        );
        if !ctx.workspace.trim().is_empty() && ctx.workspace != "." {
            sub_in.data.config.insert(
                "workspace".to_string(),
                serde_json::Value::String(ctx.workspace.clone()),
            );
        }
    }

    log(
        iter,
        LogStreamKind::System,
        format!(
            "Running sub-workflow '{}' (level {})...",
            sub_graph.name,
            depth + 1
        ),
    );

    let sub_run_id = format!(
        "{run_id}-sub{}-{}",
        depth + 1,
        crate::random_token::generate_random_token()
    );
    let sub_emit = emit.clone();
    let sub_emitter: EventEmitter = Arc::new(move |ev| {
        if concerns_the_parent(&ev) {
            sub_emit(ev);
        }
    });
    let results = ResumeSlot::default();
    let sub_outcome = execute_graph_run(GraphRun {
        run_id: sub_run_id,
        graph: sub_graph,
        backend: backend.clone(),
        llama: llama.clone(),
        open_gates: open_gates.clone(),
        cancel: cancel.clone(),
        emit: sub_emitter,
        depth: depth + 1,
        start_node_id: None,
        resume_slot: Some(results.clone()),
        checkpoint: None,
    })
    .await;
    forget_node_output(ctx, node);

    match sub_outcome {
        RunOutcomeKind::Exhausted => {
            NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, "Sub-workflow exhausted.".into())
        }
        RunOutcomeKind::Completed => {
            log(
                iter,
                LogStreamKind::System,
                "Sub-workflow completed successfully.".into(),
            );
            let last = results.lock().ok().and_then(|mut slot| slot.take());
            if let Some(output) = last.and_then(final_output) {
                ctx.node_outputs.insert(node.id.clone(), output.clone());
                ctx.node_outputs.insert(node.data.title.clone(), output);
            }
            NodeStepOutcome::Continue("ok".to_string())
        }
        RunOutcomeKind::Cancelled => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Sub-workflow cancelled.".to_string(),
        ),
        other => {
            let why = format!("Sub-workflow finished with status {other:?}.");
            log(iter, LogStreamKind::Stderr, why.clone());
            ctx.last.stderr = why;
            NodeStepOutcome::Continue("error".to_string())
        }
    }
}

/// What a workflow run by another one gives back: its last agent answer, or else the last output
/// of a step or a command.
fn final_output(state: LastRunSnapshot) -> Option<String> {
    [
        state.last.agent_output,
        state.last.custom_output,
        state.last.stdout,
    ]
    .into_iter()
    .find(|text| !text.trim().is_empty())
}
