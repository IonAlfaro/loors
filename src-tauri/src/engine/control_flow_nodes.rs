//! Deterministic state transitions for loop and collection nodes.
use super::types::{ExecutionContext, GraphNode, WorkflowGraph};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ForEachProgress {
    Item {
        index: usize,
        total: usize,
        value: String,
    },
    Done {
        total: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoopGuardProgress {
    Retry {
        max_iterations: u32,
        infinite_loop: bool,
        iteration: u32,
    },
    Exhausted {
        max_iterations: u32,
    },
    Stalled {
        reason: String,
    },
}

/// Advances one `for_each` node invocation and updates the checkpointable execution context.
pub(crate) fn advance_for_each(node: &GraphNode, ctx: &mut ExecutionContext) -> ForEachProgress {
    if !ctx.for_each_queues.contains_key(&node.id) {
        let raw_src = config_str(node, "itemsSource", "{{agent_output}}");
        let rendered = ctx.render_template(&raw_src);
        let split_mode = config_str(node, "splitMode", "auto");
        let max_items = config_u64(node, "maxItems", 0) as usize;
        let mut items = parse_items(&rendered, &split_mode);
        if max_items > 0 && items.len() > max_items {
            items.truncate(max_items);
        }
        ctx.for_each_queues.insert(node.id.clone(), items);
        ctx.for_each_index.insert(node.id.clone(), 0);
    }

    let index = *ctx.for_each_index.get(&node.id).unwrap_or(&0);
    let total = ctx.for_each_queues.get(&node.id).map(Vec::len).unwrap_or(0);
    if index < total {
        let value = ctx.for_each_queues[&node.id][index].clone();
        ctx.for_each_index.insert(node.id.clone(), index + 1);
        let own_counters = item_scope(&node.id);
        ctx.loop_counts
            .retain(|key, _| !key.starts_with(&own_counters));
        ctx.current_item = value.clone();
        ctx.current_item_index = index + 1;
        ctx.current_item_total = total;
        ctx.current_prompt = value.clone();
        ForEachProgress::Item {
            index: index + 1,
            total,
            value,
        }
    } else {
        ctx.for_each_queues.remove(&node.id);
        ctx.for_each_index.remove(&node.id);
        ForEachProgress::Done { total }
    }
}

/// The steps reachable from `port` of `node` without going through `node` again.
fn steps_after<'a>(graph: &'a WorkflowGraph, node: &GraphNode, port: &str) -> HashSet<&'a str> {
    let mut found = HashSet::new();
    let mut pending: Vec<&str> = graph
        .edges
        .iter()
        .filter(|e| e.source == node.id && e.source_handle.as_deref() == Some(port))
        .map(|e| e.target.as_str())
        .collect();
    while let Some(id) = pending.pop() {
        if id == node.id || !found.insert(id) {
            continue;
        }
        pending.extend(
            graph
                .edges
                .iter()
                .filter(|e| e.source == id)
                .map(|e| e.target.as_str()),
        );
    }
    found
}

/// Every item starts the loops inside its `for_each` afresh: the attempts one item used up are
/// not taken from the next, and a list left half way is not carried on with. A loop that also
/// goes on after the `for_each` is not its own, so it is left alone.
pub(crate) fn restart_inner_loops(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
) {
    let after = steps_after(graph, node, "done");
    let mut retried = false;
    for id in steps_after(graph, node, "each").difference(&after) {
        retried |= ctx.loop_counts.remove(*id).is_some();
        ctx.for_each_queues.remove(*id);
        ctx.for_each_index.remove(*id);
    }
    if retried {
        ctx.iteration = 1;
    }
}

pub(crate) fn condition_expression(node: &GraphNode) -> String {
    current_form(&config_str(node, "expression", "exit_code == 0"))
}

/// Conditions saved in an older form, written as today's. `contains:PASS` was offered by the
/// first Studio and never understood (it ran as `exit_code == 0`); it means the step's output
/// contains the text. `exit_code==0` without spaces is the same as `exit_code == 0`.
pub(crate) fn current_form(expr: &str) -> String {
    let trimmed = expr.trim();
    if let Some(needle) = trimmed.strip_prefix("contains:") {
        return format!("output contains {}", needle.trim());
    }
    for name in ["exit_code", "iteration"] {
        let Some(rest) = trimmed.strip_prefix(name) else {
            continue;
        };
        let rest = rest.trim_start();
        for operator in ["==", "!=", "<=", ">=", "<", ">"] {
            if let Some(value) = rest.strip_prefix(operator) {
                return format!("{name} {operator} {}", value.trim());
            }
        }
    }
    trimmed.to_string()
}

const NUMERIC_CONDITIONS: [&str; 7] = [
    "exit_code ==",
    "exit_code !=",
    "iteration <=",
    "iteration >=",
    "iteration ==",
    "iteration <",
    "iteration >",
];
const TEXT_CONDITIONS: [&str; 4] = [
    "output contains",
    "stdout contains",
    "stderr contains",
    "agent_output contains",
];

/// Whether `evaluate_condition` understands `expr` (blank means the default, `exit_code == 0`).
pub(crate) fn is_valid_condition(expr: &str) -> bool {
    let current = current_form(expr);
    let trimmed = current.as_str();
    if trimmed.starts_with("{{") {
        return super::conditions::parse(trimmed).is_some();
    }
    trimmed.is_empty()
        || TEXT_CONDITIONS
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
        || NUMERIC_CONDITIONS.iter().any(|prefix| {
            trimmed
                .strip_prefix(prefix)
                .is_some_and(|rhs| rhs.trim().parse::<i32>().is_ok())
        })
}

pub(crate) fn evaluate_condition(expr: &str, ctx: &ExecutionContext) -> bool {
    let trimmed = expr.trim();
    let code = ctx.last_exit_code.unwrap_or(-1);

    if let Some(rhs) = trimmed.strip_prefix("exit_code ==") {
        if let Ok(expected) = rhs.trim().parse::<i32>() {
            return code == expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("exit_code !=") {
        if let Ok(expected) = rhs.trim().parse::<i32>() {
            return code != expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration <=") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration <= expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration <") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration < expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration >=") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration >= expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration >") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration > expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration ==") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration == expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("output contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_stdout.contains(needle) || ctx.last_agent_output.contains(needle);
    }
    if let Some(rhs) = trimmed.strip_prefix("stdout contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_stdout.contains(needle);
    }
    if let Some(rhs) = trimmed.strip_prefix("stderr contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_stderr.contains(needle);
    }
    if let Some(rhs) = trimmed.strip_prefix("agent_output contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_agent_output.contains(needle);
    }

    code == 0
}

/// Prefix of the counters that start again with every item of the `for_each` node `id`.
fn item_scope(id: &str) -> String {
    format!("{id}\u{1f}")
}

/// Where a loop guard keeps its count: its own, or one that `resetEach` (the id of a `for_each`)
/// sets back to zero at every new item, so each item gets all of its retries.
fn loop_count_key(node: &GraphNode) -> String {
    match config_str(node, "resetEach", "").as_str() {
        "" => node.id.clone(),
        each => item_scope(each) + &node.id,
    }
}

pub(crate) fn advance_loop_guard(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
) -> LoopGuardProgress {
    let max_iterations = config_u64(node, "maxIterations", 0) as u32;
    let infinite_loop = max_iterations == 0;
    let template = config_str(
        node,
        "feedbackTemplate",
        "Previous attempt failed:\n{{stderr}}",
    );

    let count = ctx.loop_counts.entry(loop_count_key(node)).or_insert(0);
    *count += 1;
    let attempts_so_far = *count;
    ctx.loop_ledger.push(format!(
        "- Cycle #{}: Judge={} | Summary={}",
        ctx.iteration,
        truncate(&ctx.last_judge_reason, 120),
        truncate(&ctx.last_agent_output, 160)
    ));
    if ctx.loop_ledger.len() > 25 {
        ctx.loop_ledger.remove(0);
    }

    // Stagnation (see `research_store::stagnation`): the verifier scores of this run or campaign
    // have stopped improving, so another cycle would only spend more budget.
    let window = config_u64(node, "stagnationWindow", 0) as usize;
    if window > 0 {
        let min_improvement = node
            .data
            .config
            .get("minImprovement")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let stalled = super::research_store::current().and_then(|store| {
            super::research_store::stagnation(&store.scores(), window, min_improvement)
        });
        if let Some(reason) = stalled {
            return LoopGuardProgress::Stalled { reason };
        }
    }

    if infinite_loop || attempts_so_far < max_iterations {
        ctx.iteration = attempts_so_far + 1;
        ctx.current_prompt = ctx.render_template(&template);
        LoopGuardProgress::Retry {
            max_iterations,
            infinite_loop,
            iteration: ctx.iteration,
        }
    } else {
        LoopGuardProgress::Exhausted { max_iterations }
    }
}

/// A text setting of a node, without the spaces around it.
pub(super) fn config_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim()
        .to_string()
}

pub(super) fn config_u64(node: &GraphNode, key: &str, default: u64) -> u64 {
    node.data
        .config
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or(default)
}

fn parse_items(raw: &str, split_mode: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if split_mode != "lines" {
        if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']')) {
            if end > start {
                if let Ok(Value::Array(items)) =
                    serde_json::from_str::<Value>(&trimmed[start..=end])
                {
                    return items
                        .into_iter()
                        .map(|value| json_item(&value))
                        .filter(|item| !item.trim().is_empty())
                        .collect();
                }
            }
        }
        if split_mode == "json_array" {
            return Vec::new();
        }
    }
    trimmed
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches("- ")
                .trim_start_matches("* ")
                .to_string()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

fn json_item(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    format!("{}…", value.chars().take(max_chars).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(config: Value) -> GraphNode {
        serde_json::from_value(json!({
            "id": "items",
            "data": {"kind": "for_each", "title": "Items", "config": config}
        }))
        .unwrap()
    }

    fn loop_node(config: Value) -> GraphNode {
        serde_json::from_value(json!({
            "id": "loop",
            "data": {"kind": "loop_guard", "title": "Loop", "config": config}
        }))
        .unwrap()
    }

    fn context(output: &str) -> ExecutionContext {
        ExecutionContext {
            last_agent_output: output.to_string(),
            ..ExecutionContext::default()
        }
    }

    #[test]
    fn advances_json_items_and_clears_the_queue_after_the_done_edge() {
        let node = node(json!({"itemsSource":"{{agent_output}}", "splitMode":"json_array"}));
        let mut ctx = context(r#"["one",2]"#);
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Item {
                index: 1,
                total: 2,
                value: "one".into()
            }
        );
        assert_eq!(ctx.current_item_index, 1);
        assert_eq!(ctx.current_item_total, 2);
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Item {
                index: 2,
                total: 2,
                value: "2".into()
            }
        );
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Done { total: 2 }
        );
        assert!(!ctx.for_each_queues.contains_key("items"));
        assert!(!ctx.for_each_index.contains_key("items"));
    }

    #[test]
    fn a_guard_with_reset_each_gives_every_item_all_of_its_retries() {
        let items = node(json!({"itemsSource": "a\nb", "splitMode": "lines"}));
        let per_item = loop_node(json!({"maxIterations": 2, "resetEach": "items"}));
        let mut whole_run = loop_node(json!({"maxIterations": 3}));
        whole_run.id = "whole".into();
        let mut ctx = context("");
        for _ in 0..2 {
            advance_for_each(&items, &mut ctx);
            assert!(matches!(
                advance_loop_guard(&per_item, &mut ctx),
                LoopGuardProgress::Retry { .. }
            ));
            assert!(matches!(
                advance_loop_guard(&per_item, &mut ctx),
                LoopGuardProgress::Exhausted { .. }
            ));
            advance_loop_guard(&whole_run, &mut ctx);
        }
        assert_eq!(ctx.loop_counts["whole"], 2, "a plain guard keeps counting");
    }

    #[test]
    fn each_item_gets_the_attempts_of_the_loops_inside() {
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "nodes": [
                {"id": "outer", "data": {"kind": "loop_guard", "title": "Outer"}},
                {"id": "items", "data": {"kind": "for_each", "title": "Items"}},
                {"id": "work", "data": {"kind": "shell", "title": "Work"}},
                {"id": "inner", "data": {"kind": "loop_guard", "title": "Inner"}}
            ],
            "edges": [
                {"id": "1", "source": "items", "sourceHandle": "each", "target": "work"},
                {"id": "2", "source": "work", "sourceHandle": "exec", "target": "inner"},
                {"id": "3", "source": "inner", "sourceHandle": "retry", "target": "work"},
                {"id": "4", "source": "inner", "sourceHandle": "exhausted", "target": "items"},
                {"id": "5", "source": "items", "sourceHandle": "done", "target": "outer"},
                {"id": "6", "source": "outer", "sourceHandle": "retry", "target": "items"}
            ]
        }))
        .unwrap();
        let mut ctx = context("");
        ctx.iteration = 3;
        ctx.loop_counts = [("inner".to_string(), 2), ("outer".to_string(), 1)].into();
        restart_inner_loops(&graph.nodes[1], &graph, &mut ctx);
        assert_eq!(ctx.loop_counts, [("outer".to_string(), 1)].into());
        assert_eq!(ctx.iteration, 1);
    }

    #[test]
    fn enforces_max_items_and_supports_line_inputs() {
        let node = node(json!({"itemsSource":"- a\n- b\n- c", "splitMode":"lines", "maxItems":2}));
        let mut ctx = context("");
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Item {
                index: 1,
                total: 2,
                value: "a".into()
            }
        );
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Item {
                index: 2,
                total: 2,
                value: "b".into()
            }
        );
        assert_eq!(
            advance_for_each(&node, &mut ctx),
            ForEachProgress::Done { total: 2 }
        );
    }

    #[test]
    fn parses_json_embedded_in_fenced_output_and_line_bullets() {
        assert_eq!(
            parse_items(
                "Here are items:\n```json\n[\"a\", \"b\", \"c\"]\n```",
                "auto"
            ),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            parse_items("- first\n- second\n", "lines"),
            vec!["first", "second"]
        );
    }

    #[test]
    fn conditions_use_exit_codes_iterations_and_captured_text() {
        let mut ctx = context("invoice complete");
        ctx.last_exit_code = Some(7);
        ctx.iteration = 3;
        ctx.last_stdout = "verified output".into();
        assert!(evaluate_condition("exit_code == 7", &ctx));
        // Older forms still run, as what they meant.
        assert_eq!(current_form("contains:PASS"), "output contains PASS");
        assert_eq!(current_form("exit_code==0"), "exit_code == 0");
        assert_eq!(current_form("iteration<=3"), "iteration <= 3");
        assert!(is_valid_condition(&current_form("contains:PASS")));
        assert!(evaluate_condition(&current_form("contains:verified"), &ctx));
        assert!(!evaluate_condition(&current_form("contains:absent"), &ctx));
        assert!(evaluate_condition(&current_form("exit_code==7"), &ctx));
        assert!(evaluate_condition("exit_code != 0", &ctx));
        assert!(evaluate_condition("iteration <= 3", &ctx));
        assert!(evaluate_condition("iteration < 4", &ctx));
        assert!(evaluate_condition("iteration >= 3", &ctx));
        assert!(evaluate_condition("stdout contains 'verified'", &ctx));
        assert!(evaluate_condition(
            "agent_output contains \"complete\"",
            &ctx
        ));
        assert!(!evaluate_condition("stderr contains failed", &ctx));
        assert!(!evaluate_condition("unsupported expression", &ctx));
        assert!(is_valid_condition(""));
        assert!(is_valid_condition("iteration > 2"));
        assert!(is_valid_condition("agent_output contains \"DONE\""));
        assert!(!is_valid_condition("exit_code = 0"));
        assert!(!is_valid_condition("iteration <= three"));
    }

    #[test]
    fn loop_guard_records_feedback_and_stops_at_its_iteration_limit() {
        let node = loop_node(json!({"maxIterations":2, "feedbackTemplate":"Review: {{stderr}}"}));
        let mut ctx = context("");
        ctx.last_stderr = "missing field".into();
        ctx.last_agent_output = "draft".into();
        ctx.last_judge_reason = "needs work".into();
        assert_eq!(
            advance_loop_guard(&node, &mut ctx),
            LoopGuardProgress::Retry {
                max_iterations: 2,
                infinite_loop: false,
                iteration: 2
            }
        );
        assert_eq!(ctx.current_prompt, "Review: missing field");
        assert_eq!(ctx.loop_counts["loop"], 1);
        assert_eq!(ctx.loop_ledger.len(), 1);
        assert_eq!(
            advance_loop_guard(&node, &mut ctx),
            LoopGuardProgress::Exhausted { max_iterations: 2 }
        );
        assert_eq!(ctx.loop_counts["loop"], 2);
        assert_eq!(ctx.loop_ledger.len(), 2);
    }
}
