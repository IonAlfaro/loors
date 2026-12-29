use super::model::{ConnectedModel, MODEL_CANCELLED};
use super::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_llm_judge_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let rubric = config_str(
                node,
                "rubric",
                "Evaluate whether the current change solves the goal without regressions. Reply with JSON: {\"decision\":\"pass\"|\"fail\",\"reason\":\"...\"}",
            );
    let input_tpl = config_str(
                node,
                "inputTemplate",
                "Goal: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemory:\n{{memory}}",
            );
    let iter = ctx.iteration;
    let mut eval_input = ctx.render_template(&input_tpl);
    if !input_tpl.contains("{{agent_output}}")
        && !ctx.last_agent_output.trim().is_empty()
        && eval_input.trim().len() < 80
    {
        eval_input.push_str(&format!(
            "\n\nAutomatic evidence from the agent:\n{}",
            truncate(&ctx.last_agent_output, 2500)
        ));
    }
    if !input_tpl.contains("{{loop_ledger}}") && !ctx.loop_ledger.is_empty() {
        eval_input.push_str(&format!(
            "\n\nPrevious cycles:\n{}",
            ctx.loop_ledger.join("\n")
        ));
    }

    let strict_verdict = config_bool(node, "strictVerdict", true);
    let model = match ConnectedModel::find(node, graph, node_map, backend) {
        Ok(model) => model,
        Err(missing) => return judge_unavailable(&missing.reason("judge")),
    };
    log(
        iter,
        LogStreamKind::System,
        format!("LLM Judge evaluating with '{}'...", model.path),
    );
    let lease = match model.lease(llama, cancel).await {
        Ok(lease) => lease,
        Err(err) => return judge_unavailable(&err),
    };
    let request = model.decision_request(
        node,
        vec![
            ChatMessage::text(
                "system",
                format!("{rubric}\nReply ONLY with a valid JSON object with the keys \"decision\" (\"pass\" or \"fail\") and \"reason\" (short string)."),
            ),
            ChatMessage {
                image_paths: judge_images(node, ctx),
                ..ChatMessage::text("user", eval_input)
            },
        ],
    );
    if let Err(outcome) = reserve_llm_call(ctx) {
        return outcome;
    }
    let port = lease.as_ref().map(|lease| lease.port);
    let (passed, reason) = match model.ask(llama, port, request, cancel, |_, _| {}).await {
        Ok(answer) if answer.finish_reason.as_deref() == Some("length") => {
            return judge_unavailable("truncated response")
        }
        Ok(answer) => match structured_verdict(&answer.content, strict_verdict) {
            Some(verdict) => verdict,
            None => return judge_unavailable("invalid verdict"),
        },
        Err(err) if err == MODEL_CANCELLED => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Run stopped during LLM Judge.".to_string(),
            )
        }
        Err(err) => return judge_unavailable(&err),
    };

    ctx.last_judge_reason = reason.clone();
    log(
        iter,
        LogStreamKind::Agent,
        format!(
            "LLM Judge => {} | {}",
            if passed { "PASS" } else { "FAIL" },
            reason
        ),
    );
    if !passed && find_next_node(&graph.edges, &node.id, "fail").is_none() {
        NodeStepOutcome::Finish(RunOutcomeKind::Failed, reason)
    } else {
        NodeStepOutcome::Continue(if passed { "pass" } else { "fail" }.to_string())
    }
}

fn judge_images(node: &GraphNode, ctx: &ExecutionContext) -> Vec<String> {
    opt_config_str(node, "imagePath")
        .map(|raw| ctx.render_template(&raw))
        .and_then(|path| {
            if crate::tools::commands::isolated_tools_required() {
                crate::tools::resolve_safe_path(&ctx.workspace, &path)
                    .ok()
                    .and_then(|safe| safe.to_str().map(str::to_string))
            } else {
                resolve_image_path(&ctx.workspace, &path)
            }
        })
        .into_iter()
        .collect()
}
