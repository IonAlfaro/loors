use super::*;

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
    if depth >= 5 {
        let msg = "Maximum sub-workflow depth reached (5).".to_string();
        log(iter, LogStreamKind::Stderr, msg.clone());
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
    }

    let wf_path = config_str(node, "workflowPath", "");
    let input_tpl = config_str(node, "inputTemplate", "{{current_prompt}}");
    if wf_path.trim().is_empty() {
        log(
            iter,
            LogStreamKind::Stderr,
            "Sub-workflow has no .loors.json path configured.".into(),
        );
        return NodeStepOutcome::Continue("error".to_string());
    }

    let raw = match (|| -> std::io::Result<String> {
        use std::io::Read;
        let root = std::fs::canonicalize(&ctx.workspace)?;
        let candidate = root.join(&wf_path).canonicalize()?;
        if !candidate.starts_with(&root) || !candidate.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Subworkflow outside workspace",
            ));
        }
        let mut raw = String::new();
        std::fs::File::open(candidate)?
            .take(4 * 1024 * 1024 + 1)
            .read_to_string(&mut raw)?;
        if raw.len() > 4 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Subworkflow exceeds size limit",
            ));
        }
        Ok(raw)
    })() {
        Ok(r) => r,
        Err(e) => {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Could not read sub-workflow '{}': {e}", wf_path),
            );
            return NodeStepOutcome::Continue("error".to_string());
        }
    };

    let mut sub_graph: WorkflowGraph = match serde_json::from_str(&raw) {
        Ok(g) => g,
        Err(e) => {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Invalid sub-workflow JSON: {e}"),
            );
            return NodeStepOutcome::Continue("error".to_string());
        }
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
