use super::*;
use crate::engine::subflows;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_subgraph_node(
    run_id: &str,
    node: &GraphNode,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    depth: u8,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    if depth >= subflows::MAX_DEPTH {
        let msg = "Maximum sub-workflow depth reached (5).".to_string();
        log(iter, LogStreamKind::Stderr, msg.clone());
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
    }

    let input_tpl = config_str(node, "inputTemplate", "{{current_prompt}}");
    let fail = |msg: String| {
        log(iter, LogStreamKind::Stderr, msg);
        NodeStepOutcome::Continue("error".to_string())
    };
    // A published workflow carries its sub-workflows; on this machine they are files.
    let loaded = subflows::embedded(node).unwrap_or_else(|| {
        let wf_path = config_str(node, "workflowPath", "");
        if wf_path.trim().is_empty() {
            return Err("Sub-workflow has no .loors.json path configured.".into());
        }
        let raw = subflows::read(&ctx.workspace, &wf_path)
            .map_err(|e| format!("Could not read sub-workflow '{wf_path}': {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("Invalid sub-workflow JSON: {e}"))
    });
    let mut sub_graph: WorkflowGraph = match loaded {
        Ok(graph) => graph,
        Err(e) => return fail(e),
    };

    // Inject parent's rendered prompt and workspace into sub-workflow task_input
    let injected_prompt = ctx.render_template(&input_tpl);
    if let Some(sub_in) = sub_graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == "task_input")
    {
        sub_in.data.config.insert(
            "prompt".to_string(),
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
        crate::headless::generate_random_token()
    );
    let sub_emit = emit.clone();
    let sub_emitter: EventEmitter = Arc::new(move |ev| {
        // Forward logs and human gates from sub-workflow, keep parent run lifecycle clean
        if matches!(
            ev,
            EngineEvent::NodeLog { .. } | EngineEvent::HumanGateWaiting { .. }
        ) {
            sub_emit(ev);
        }
    });
    let sub_outcome = execute_graph_with_depth(
        sub_run_id,
        sub_graph,
        backend.clone(),
        llama.clone(),
        gate_slot.clone(),
        cancel.clone(),
        sub_emitter,
        depth + 1,
        None,
        None,
    )
    .await;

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
            NodeStepOutcome::Continue("ok".to_string())
        }
        RunOutcomeKind::Cancelled => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Sub-workflow cancelled.".to_string(),
        ),
        other => {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Sub-workflow finished with status {:?}.", other),
            );
            NodeStepOutcome::Continue("error".to_string())
        }
    }
}
