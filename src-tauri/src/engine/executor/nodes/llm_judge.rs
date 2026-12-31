//! The `llm_judge` node: a model passes or fails a result against a rubric.

use super::model::{no_decision, ConnectedModel};
use crate::engine::executor::graph_helpers::find_next_node;
use crate::engine::executor::helpers::judge_unavailable;
use crate::engine::executor::parsing::structured_verdict;
use crate::engine::executor::run_state::reserve_llm_call;
use crate::engine::executor::{NodeCall, NodeStepOutcome};
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind};
use crate::inference::{resolve_image_path, ChatMessage};
use crate::text::truncate;

pub(in crate::engine::executor) async fn run_llm_judge_node(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall {
        node,
        graph,
        node_map,
        backend,
        llama,
        cancel,
        ..
    } = call;
    let rubric = node.text("rubric",
                "Evaluate whether the current change solves the goal without regressions. Reply with JSON: {\"decision\":\"pass\"|\"fail\",\"reason\":\"...\"}",
            );
    let input_tpl = node.text("inputTemplate",
                "Goal: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemory:\n{{memory}}",
            );
    let iter = ctx.iteration;
    let mut eval_input = ctx.render_template(&input_tpl);
    if !input_tpl.contains("{{agent_output}}")
        && !ctx.last.agent_output.trim().is_empty()
        && eval_input.trim().len() < 80
    {
        eval_input.push_str(&format!(
            "\n\nAutomatic evidence from the agent:\n{}",
            truncate(&ctx.last.agent_output, 2500)
        ));
    }
    if !input_tpl.contains("{{loop_ledger}}") && !ctx.loop_ledger.is_empty() {
        eval_input.push_str(&format!(
            "\n\nPrevious cycles:\n{}",
            ctx.loop_ledger.join("\n")
        ));
    }

    let strict_verdict = node.flag("strictVerdict", true);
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
        Err(err) => return no_decision(&err, "LLM Judge"),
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
                reasoning: None,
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
        Err(err) => return no_decision(&err, "LLM Judge"),
    };

    ctx.last.judge_reason = reason.clone();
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
    node.optional("imagePath")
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
