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

    let connected_model = find_connected_model_node(graph, node_map, &node.id);
    let installed_runtime = find_installed_binary(backend.clone());
    let Some(model_node) = connected_model else {
        return judge_unavailable("connect a model to the dispatcher");
    };
    let model_path = config_str(model_node, "modelPath", "");
    let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
    if !is_cloud && (installed_runtime.is_none() || !Path::new(&model_path).exists()) {
        return judge_unavailable("model or runtime not found");
    }

    let (port_res, model_profile) = if is_cloud {
        log(
            iter,
            LogStreamKind::System,
            format!(
                "LLM Dispatcher clasificando con Cloud/API '{}'...",
                model_path
            ),
        );
        (Ok(None), crate::inference::ModelTuningProfile::default())
    } else {
        let rt = installed_runtime.unwrap();
        let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
        let (load_cfg, prof) = resolve_load_config_with_profile(
            rt.binary_path,
            &model_path,
            if raw_ctx > 0 { Some(raw_ctx) } else { None },
            opt_config_str(model_node, "mmprojPath"),
        );
        log(
            iter,
            LogStreamKind::System,
            format!("LLM Dispatcher clasificando con '{}'...", model_path),
        );
        (
            llama
                .lease_for_request(load_cfg, Some(cancel))
                .await
                .map(Some),
            prof,
        )
    };

    let port_opt = match port_res {
        Ok(p) => p,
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

    let req = ChatRequest {
                messages: vec![
                    ChatMessage {
                        role: "system".into(),
                        content: Some(format!(
                            "{instructions}\n\nAvailable routes:\n{route_lines}\nReply ONLY with a valid JSON object with the keys \"route\" (one of the exact IDs above or \"fallback\") and \"reason\" (brief explanation)."
                        )),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: Some(eval_input),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    },
                ],
                tools: Vec::new(),
                temperature: 0.1,
                top_p: Some(model_profile.top_p),
                max_tokens: None,
                min_p: Some(model_profile.min_p),
                repeat_penalty: Some(model_profile.repeat_penalty),
                seed: Some(model_profile.seed),
                reasoning_effort: opt_config_str(node, "reasoningEffort")
                    .or_else(|| Some("low".to_string())),
            };
    if let Err(outcome) = reserve_llm_call(ctx) {
        return outcome;
    }
    let disp_res = if let Some(lease) = port_opt.as_ref() {
        llama
            .chat_stream(lease.port, req, Some(cancel), |_, _| {})
            .await
    } else {
        crate::inference::cloud::chat_stream_cloud(&model_path, req, Some(cancel), |_, _| {}).await
    };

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
        Err(err) if err == "__CANCELLED__" => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Run stopped during LLM Dispatcher.".to_string(),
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
        format!("LLM Dispatcher => {} | {}", chosen_route, reason),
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
