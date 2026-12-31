use super::*;

pub(in crate::engine::executor) fn run_trigger_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let trigger_type = config_str(node, "triggerType", "webhook");
    let ws = config_str(node, "workspace", "");
    if !ws.trim().is_empty() && (ctx.workspace.trim().is_empty() || ctx.workspace == ".") {
        ctx.workspace = ws.trim().to_string();
    }
    let payload = config_str(node, "payloadTemplate", "");
    if !payload.trim().is_empty() && ctx.initial_prompt.is_empty() {
        ctx.initial_prompt = payload.clone();
        ctx.current_prompt = payload.clone();
    }
    let e_from = config_str(node, "lastEmailFrom", "");
    if !e_from.is_empty() {
        ctx.last_email_from = e_from;
    }
    let e_subj = config_str(node, "lastEmailSubject", "");
    if !e_subj.is_empty() {
        ctx.last_email_subject = e_subj;
    }
    let e_mid = config_str(node, "lastEmailMessageId", "");
    if !e_mid.is_empty() {
        ctx.last_email_message_id = e_mid;
    }
    let e_att = config_str(node, "lastEmailAttachments", "");
    if !e_att.is_empty() {
        ctx.last_email_attachments = e_att;
    }
    log(
        ctx.iteration,
        LogStreamKind::System,
        format!("Trigger ({trigger_type}) fired."),
    );
    NodeStepOutcome::Continue("exec".to_string())
}

pub(in crate::engine::executor) fn run_task_input_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let workspace = config_str(node, "workspace", ".");
    let prompt = config_str(node, "prompt", "");
    // "." means nobody chose a folder: the one a trigger brought stays.
    let workspace = match workspace.trim() {
        "" | "." if !ctx.workspace.trim().is_empty() => ctx.workspace.clone(),
        _ => workspace,
    };
    ctx.workspace = workspace.clone();
    let merged_prompt = if !ctx.initial_prompt.is_empty() && ctx.initial_prompt != prompt {
        format!("{prompt}\n\n{}", ctx.initial_prompt)
    } else {
        prompt.clone()
    };
    if merged_prompt.trim().is_empty()
        && node
            .data
            .config
            .get("requirePrompt")
            .and_then(|value| value.as_bool())
            == Some(true)
    {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Enter the task in the input node.".to_string(),
        );
    }
    ctx.initial_prompt = merged_prompt.clone();
    ctx.current_prompt = merged_prompt;
    log(
        ctx.iteration,
        LogStreamKind::System,
        format!("Workspace: {workspace} | Prompt: {prompt}"),
    );
    NodeStepOutcome::Continue("exec".to_string())
}

pub(in crate::engine::executor) fn run_workspace_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let raw_path = config_str(node, "path", "");
    let rendered = ctx.render_template(raw_path.trim());
    let iter = ctx.iteration;
    if rendered.trim().is_empty() {
        let msg = "Workspace node has no folder configured.".to_string();
        log(iter, LogStreamKind::Stderr, msg.clone());
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
    }
    ctx.workspace = rendered.trim().to_string();
    log(
        iter,
        LogStreamKind::System,
        format!("📁 Active workspace changed to: {}", ctx.workspace),
    );
    NodeStepOutcome::Continue("exec".to_string())
}

pub(in crate::engine::executor) fn run_condition_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let expr = crate::engine::control_flow_nodes::condition_expression(node);
    use crate::engine::{conditions, control_flow_nodes};
    let passed = if expr.trim().starts_with("{{") {
        let result = conditions::parse(&expr)
            .ok_or_else(|| format!("The condition '{expr}' is not understood."))
            .and_then(|condition| conditions::evaluate(&condition, ctx));
        match result {
            Ok(passed) => passed,
            Err(message) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, message),
        }
    } else {
        control_flow_nodes::evaluate_condition(&expr, ctx)
    };
    log(
        ctx.iteration,
        LogStreamKind::System,
        format!(
            "Evaluating '{}' (exit_code={:?}, iter={}) => {}",
            expr, ctx.last_exit_code, ctx.iteration, passed
        ),
    );
    NodeStepOutcome::Continue(if passed { "true" } else { "false" }.to_string())
}

pub(in crate::engine::executor) fn run_loop_guard_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    match crate::engine::control_flow_nodes::advance_loop_guard(node, ctx) {
        crate::engine::control_flow_nodes::LoopGuardProgress::Retry {
            max_iterations,
            infinite_loop,
            iteration,
        } => {
            emit(EngineEvent::IterationChanged {
                run_id: run_id.to_string(),
                iteration,
                max_iterations,
            });
            log(
                iteration,
                LogStreamKind::System,
                if infinite_loop {
                    format!(
                        "Continuous cycle #{iteration}: advancing to the next autonomous cycle."
                    )
                } else {
                    format!("Retrying loop: iteration {iteration}/{max_iterations} — injecting feedback.")
                },
            );
            NodeStepOutcome::Continue("retry".to_string())
        }
        crate::engine::control_flow_nodes::LoopGuardProgress::Stalled { reason } => {
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!("Loop Guard stalled. {reason}"),
            );
            ctx.last_judge_reason = reason.clone();
            if find_next_node(&graph.edges, &node.id, "stalled").is_some() {
                NodeStepOutcome::Continue("stalled".to_string())
            } else {
                NodeStepOutcome::Finish(
                    RunOutcomeKind::Exhausted,
                    format!("Loop Guard stalled. {reason}"),
                )
            }
        }
        crate::engine::control_flow_nodes::LoopGuardProgress::Exhausted { max_iterations } => {
            let msg = format!(
                "Loop Guard exhausted: reached the maximum of {max_iterations} iterations."
            );
            log(ctx.iteration, LogStreamKind::System, msg.clone());
            if find_next_node(&graph.edges, &node.id, "exhausted").is_some() {
                NodeStepOutcome::Continue("exhausted".to_string())
            } else {
                let summary = if ctx.last_judge_reason.is_empty() {
                    msg
                } else {
                    format!("{msg} Last evaluation: {}", ctx.last_judge_reason)
                };
                NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, summary)
            }
        }
    }
}

pub(in crate::engine::executor) fn run_context_compactor_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let template = config_str(
                node,
                "template",
                "Goal: {{prompt}}\nIteration: {{iteration}}\nLast error:\n{{stderr}}\nCurrent diff:\n{{git_diff}}",
            );
    let max_chars = config_u64(node, "maxChars", 4000) as usize;
    let rendered = ctx.render_template(&template);
    let compacted = truncate(&rendered, max_chars);
    ctx.current_prompt = compacted.clone();
    log(
        ctx.iteration,
        LogStreamKind::System,
        format!(
            "Context Compactor: context compacted to {} characters.",
            compacted.chars().count()
        ),
    );
    NodeStepOutcome::Continue("exec".to_string())
}

pub(in crate::engine::executor) fn run_for_each_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    match crate::engine::control_flow_nodes::advance_for_each(node, ctx) {
        crate::engine::control_flow_nodes::ForEachProgress::Item {
            index,
            total,
            value,
        } => {
            crate::engine::control_flow_nodes::restart_inner_loops(node, graph, ctx);
            log(
                iter,
                LogStreamKind::System,
                format!("For Each [{index}/{total}]: {}", truncate(&value, 160)),
            );
            NodeStepOutcome::Continue("each".to_string())
        }
        crate::engine::control_flow_nodes::ForEachProgress::Done { total } => {
            log(
                iter,
                LogStreamKind::System,
                format!("For Each completed ({total} items)."),
            );
            NodeStepOutcome::Continue("done".to_string())
        }
    }
}

#[cfg(test)]
#[test]
fn an_output_can_end_the_run_as_incomplete() {
    let end = |config: serde_json::Value| {
        let node: GraphNode = serde_json::from_value(serde_json::json!({
            "id": "out", "data": {"kind": "output", "title": "Out", "config": config}
        }))
        .unwrap();
        run_output_node(&node, &mut ExecutionContext::default(), &|_, _, _| {})
    };
    assert!(matches!(
        end(serde_json::json!({"label": "Done"})),
        NodeStepOutcome::Finish(RunOutcomeKind::Completed, _)
    ));
    assert!(matches!(
        end(serde_json::json!({"label": "Not finished", "result": "incomplete"})),
        NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, _)
    ));
}

pub(in crate::engine::executor) fn run_output_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let label = opt_config_str(node, "labelTemplate")
        .map(|template| ctx.render_template(&template))
        .unwrap_or_else(|| config_str(node, "label", "Completed"));
    let summary = format!(
        "{label} after {} iteration(s) (exit_code={:?}).",
        ctx.iteration, ctx.last_exit_code
    );
    log(ctx.iteration, LogStreamKind::System, summary.clone());
    let outcome = if config_str(node, "result", "") == "incomplete" {
        RunOutcomeKind::Exhausted
    } else {
        RunOutcomeKind::Completed
    };
    NodeStepOutcome::Finish(outcome, summary)
}
