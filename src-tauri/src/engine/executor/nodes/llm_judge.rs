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
                "Objetivo: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemoria:\n{{memory}}",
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
            "\n\nHistorial de ciclos previos:\n{}",
            ctx.loop_ledger.join("\n")
        ));
    }

    let connected_model = find_connected_model_node(graph, node_map, &node.id);
    let installed_runtime = find_installed_binary(backend.clone());
    let strict_verdict = node
        .data
        .config
        .get("strictVerdict")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);

    let (passed, reason) = if let Some(model_node) = connected_model {
        let model_path = config_str(model_node, "modelPath", "");
        let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
        if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
            let judge_images: Vec<String> = opt_config_str(node, "imagePath")
                .map(|raw| ctx.render_template(&raw))
                .and_then(|p| {
                    if crate::tools::commands::isolated_tools_required() {
                        crate::tools::resolve_safe_path(&ctx.workspace, &p)
                            .ok()
                            .and_then(|safe| safe.to_str().map(str::to_string))
                    } else {
                        resolve_image_path(&ctx.workspace, &p)
                    }
                })
                .into_iter()
                .collect();

            let (port_res, model_profile) = if is_cloud {
                log(
                    iter,
                    LogStreamKind::System,
                    format!("LLM Judge evaluando con Cloud/API '{}'...", model_path),
                );
                (Ok(None), crate::inference::ModelTuningProfile::default())
            } else {
                let rt = installed_runtime
                    .expect("installed runtime is resolved before local inference");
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
                    format!("LLM Judge evaluando con '{}'...", model_path),
                );
                (
                    llama
                        .lease_for_request(load_cfg, Some(cancel))
                        .await
                        .map(Some),
                    prof,
                )
            };

            match port_res {
                Ok(port_opt) => {
                    let req = ChatRequest {
                                messages: vec![
                                    ChatMessage {
                                        role: "system".into(),
                                        content: Some(format!(
                                            "{rubric}\nReply ONLY with a valid JSON object with the keys \"decision\" (\"pass\" or \"fail\") and \"reason\" (short string)."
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
                                        image_paths: judge_images,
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
                    let judge_res = if let Some(lease) = port_opt.as_ref() {
                        llama
                            .chat_stream(lease.port, req, Some(cancel), |_, _| {})
                            .await
                    } else {
                        crate::inference::cloud::chat_stream_cloud(
                            &model_path,
                            req,
                            Some(cancel),
                            |_, _| {},
                        )
                        .await
                    };
                    match judge_res {
                        Ok(resp) => {
                            if resp.finish_reason.as_deref() == Some("length") {
                                return judge_unavailable("truncated response");
                            }
                            match structured_verdict(&resp.content, strict_verdict) {
                                Some(verdict) => verdict,
                                None => return judge_unavailable("invalid verdict"),
                            }
                        }
                        Err(err) if err == "__CANCELLED__" => {
                            return NodeStepOutcome::Finish(
                                RunOutcomeKind::Cancelled,
                                "Run stopped during LLM Judge.".to_string(),
                            );
                        }
                        Err(err) => return judge_unavailable(&err),
                    }
                }
                Err(err) => return judge_unavailable(&err),
            }
        } else {
            return judge_unavailable("model or runtime not found");
        }
    } else {
        return judge_unavailable("connect a model to the judge");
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
