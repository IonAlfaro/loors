//! The `json_validator` node: checks data against its schema and rules.

use crate::engine::executor::graph_helpers::find_next_node;
use crate::engine::executor::parsing::validate_json_output;
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};

pub(in crate::engine::executor) async fn run_json_validator_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let raw_src = node.text("sourceTemplate", "{{agent_output}}");
    let rendered = ctx.render_template(&raw_src);
    let expect_type = node.text("expectType", "object");
    let required_raw = node.text("requiredKeys", "");
    let required_keys: Vec<String> = required_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // Deterministic checks on the values (tax ids, IBANs, totals...) run after the shape check.
    let rules = match crate::data_rules::parse_rules(&node.text("rules", "")) {
        Ok(rules) => rules,
        Err(err) => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Failed,
                format!("Invalid validation rules: {err}"),
            )
        }
    };
    let shaped = validate_json_output(&rendered, &expect_type, &required_keys);
    if shaped.is_err() {
        // What was refused, not the data of the item before it.
        ctx.last.custom_output = rendered;
    }
    let checked = shaped.and_then(|clean| {
        if rules.is_empty() {
            return Ok(clean);
        }
        let data: serde_json::Value =
            serde_json::from_str(&clean).unwrap_or(serde_json::Value::Null);
        let failures = crate::data_rules::evaluate(&data, &rules);
        if failures.is_empty() {
            Ok(clean)
        } else {
            // The data stays available ({{custom_output}}) so a reviewer can see and fix it.
            ctx.last.custom_output = clean.clone();
            ctx.node_outputs.insert(node.id.clone(), clean);
            Err(format!(
                "{} check(s) failed:
{}",
                failures.len(),
                crate::data_rules::describe(&failures)
            ))
        }
    });
    match checked {
        Ok(clean_json) => {
            ctx.last.custom_output = clean_json.clone();
            ctx.node_outputs.insert(node.id.clone(), clean_json.clone());
            log(
                iter,
                LogStreamKind::System,
                format!("JSON valid ({} chars).", clean_json.len()),
            );
            NodeStepOutcome::Continue("valid".to_string())
        }
        Err(err_msg) => {
            ctx.last.stderr = err_msg.clone();
            ctx.last.judge_reason = err_msg.clone();
            log(
                iter,
                LogStreamKind::Stderr,
                format!("JSON invalid: {err_msg}"),
            );
            if find_next_node(&graph.edges, &node.id, "invalid").is_some() {
                NodeStepOutcome::Continue("invalid".to_string())
            } else {
                NodeStepOutcome::Finish(RunOutcomeKind::Failed, err_msg)
            }
        }
    }
}
