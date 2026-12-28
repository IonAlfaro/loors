use super::model::{ConnectedModel, MODEL_CANCELLED};
use super::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_llm_dispatcher_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let routes = parse_dispatcher_routes(node.data.config.get("routes"));
    let instructions = ctx.render_template(&config_str(
                node,
                "instructions",
                "Classify the content into the most suitable route according to each destination's description.",
            ));
    let input_tpl = config_str(node, "inputTemplate", "{{current_prompt}}");
    let iter = ctx.iteration;
    let mut eval_input = ctx.render_template(&input_tpl);
    if !input_tpl.contains("{{agent_output}}")
        && !ctx.last_agent_output.trim().is_empty()
        && eval_input.trim().len() < 80
    {
        eval_input.push_str(&format!(
            "\n\nAgent context:\n{}",
            truncate(&ctx.last_agent_output, 2500)
        ));
    }

    let model = match ConnectedModel::find(node, graph, node_map, backend) {
        Ok(model) => model,
        Err(missing) => return judge_unavailable(&missing.reason("dispatcher")),
    };
    log(
        iter,
        LogStreamKind::System,
        format!("LLM Router classifying with '{}'...", model.path),
    );
    let lease = match model.lease(llama, cancel).await {
        Ok(lease) => lease,
        Err(err) => return judge_unavailable(&err),
    };

    let mut route_lines = String::new();
    for r in &routes {
        route_lines.push_str(&format!(
            "- \"{}\": {} — {}\n",
            r.id, r.label, r.description
        ));
    }
    route_lines.push_str("- \"fallback\": Only if no earlier route fits.\n");

    let request = model.decision_request(
        node,
        vec![
            ChatMessage::text(
                "system",
                format!("{instructions}\n\nAvailable routes:\n{route_lines}\nReply ONLY with a valid JSON object with the keys \"route\" (one of the exact IDs above or \"fallback\") and \"reason\" (brief explanation)."),
            ),
            ChatMessage::text("user", eval_input),
        ],
    );
    if let Err(outcome) = reserve_llm_call(ctx) {
        return outcome;
    }
    let port = lease.as_ref().map(|lease| lease.port);
    let disp_res = model.ask(llama, port, request, cancel, |_, _| {}).await;

    let (chosen_route, reason) = match disp_res {
        Ok(resp) => {
            if resp.finish_reason.as_deref() == Some("length") {
                return judge_unavailable("truncated response");
            }
            match parse_dispatcher_verdict(&resp.content, &routes) {
                Some(v) => v,
                None => return judge_unavailable("invalid route returned"),
            }
        }
        Err(err) if err == MODEL_CANCELLED => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Run stopped during LLM Router.".to_string(),
            );
        }
        Err(err) => return judge_unavailable(&err),
    };

    ctx.last_dispatch_route = chosen_route.clone();
    ctx.last_dispatch_reason = reason.clone();
    let summary_json = serde_json::json!({
        "route": chosen_route,
        "reason": reason,
    })
    .to_string();
    ctx.node_outputs
        .insert(node.id.clone(), summary_json.clone());
    ctx.node_outputs
        .insert(node.data.title.clone(), summary_json);

    log(
        iter,
        LogStreamKind::Agent,
        format!("LLM Router => {} | {}", chosen_route, reason),
    );
    if find_next_node(&graph.edges, &node.id, &chosen_route).is_some() {
        NodeStepOutcome::Continue(chosen_route)
    } else if chosen_route != "fallback"
        && find_next_node(&graph.edges, &node.id, "fallback").is_some()
    {
        log(
            iter,
            LogStreamKind::System,
            format!("Route '{chosen_route}' has no connected output; using 'fallback'."),
        );
        NodeStepOutcome::Continue("fallback".to_string())
    } else {
        NodeStepOutcome::Continue(chosen_route)
    }
}
