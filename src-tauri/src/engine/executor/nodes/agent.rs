use super::*;

mod synthesis;
mod token_sink;
mod toolbox;

use self::synthesis::final_synthesis;
use self::token_sink::TokenSink;
use self::toolbox::AgentToolbox;

/// How many times one agent node hands a schema-breaking tool call back to the model before failing.
const MAX_INVALID_TOOL_ARGS_RETRIES: u32 = 3;

/// Most characters of one tool result an agent reads: a whole `read_file` page (18 KB) fits.
const MAX_TOOL_RESULT_CHARS: usize = 20_000;

/// A tool result within the limit. A longer one keeps its start and its end: the end of a build
/// or test log is where the errors are.
fn tool_output_excerpt(text: &str) -> String {
    let length = text.chars().count();
    if length <= MAX_TOOL_RESULT_CHARS {
        return text.to_string();
    }
    let half = MAX_TOOL_RESULT_CHARS / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(length - half).collect();
    format!(
        "{start}\n[… {} characters left out …]\n{end}",
        length - 2 * half
    )
}

#[cfg(test)]
#[test]
fn a_long_tool_result_keeps_its_end() {
    let log = format!("start{}error: the last line", "x".repeat(50_000));
    let shown = tool_output_excerpt(&log);
    assert!(shown.starts_with("start") && shown.ends_with("error: the last line"));
    assert!(shown.chars().count() < MAX_TOOL_RESULT_CHARS + 100);
    assert_eq!(tool_output_excerpt("short"), "short");
}

/// Seconds to wait before each new attempt of an agent step whose model failed.
const RETRY_WAITS: [u64; 5] = [3, 20, 60, 180, 600];

/// Failures that another attempt cannot fix: the setup is wrong, not the moment.
fn worth_retrying(outcome: &RunOutcomeKind, message: &str) -> bool {
    match outcome {
        RunOutcomeKind::Exhausted => agent_gave_no_answer(message),
        RunOutcomeKind::Failed => {
            !message.starts_with("GGUF model not found")
                && ![
                    "error 400",
                    "error 401",
                    "error 402",
                    "error 403",
                    "error 404",
                ]
                .iter()
                .any(|code| message.contains(code))
        }
        _ => false,
    }
}

#[cfg(test)]
#[test]
fn only_failures_of_the_moment_are_retried() {
    use RunOutcomeKind::{Cancelled, Exhausted, Failed};
    for (outcome, message) in [
        (Failed, "API error 503 Service Unavailable"),
        (Failed, "error sending request for url"),
        (Exhausted, AGENT_NO_ANSWER),
        (Exhausted, AGENT_SYNTHESIS_TRUNCATED),
    ] {
        assert!(worth_retrying(&outcome, message), "{message}");
    }
    for (outcome, message) in [
        (Failed, "API error 401 Unauthorized"),
        (Failed, "GGUF model not found at 'x'."),
        (Exhausted, "LLM call budget exhausted"),
        (Cancelled, "Run stopped by the user."),
    ] {
        assert!(!worth_retrying(&outcome, message), "{message}");
    }
}

/// Runs an agent node, starting it again with a clean conversation up to `retries` times when the
/// model server drops, is busy or answers nothing. Long runs depend on it: a workflow that has
/// worked for hours must not end over one lost connection.
#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_agent_node_with_retries(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let retries = config_u64(node, "retries", 0).min(20) as usize;
    let mut attempt = 0;
    loop {
        let result = run_agent_node(
            run_id, node, graph, node_map, backend, llama, ctx, cancel, emit, log,
        )
        .await;
        let NodeStepOutcome::Finish(outcome, message) = &result else {
            return result;
        };
        if attempt >= retries || !worth_retrying(outcome, message) {
            return result;
        }
        let wait = RETRY_WAITS[attempt.min(RETRY_WAITS.len() - 1)];
        attempt += 1;
        log(
            ctx.iteration,
            LogStreamKind::System,
            format!("The step failed: {message} Trying again in {wait} s ({attempt}/{retries})."),
        );
        let until = tokio::time::Instant::now() + Duration::from_secs(wait);
        while tokio::time::Instant::now() < until {
            if cancel.load(Ordering::SeqCst) {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Run stopped by the user.".to_string(),
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let connected_model = find_connected_model_node(graph, node_map, &node.id);
    let installed_runtime = find_installed_binary(backend.clone());
    let iter = ctx.iteration;
    let node_ws = effective_workspace(graph, node_map, node, ctx);

    if let Some(model_node) = connected_model {
        let model_path = config_str(model_node, "modelPath", "");
        let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
        if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
            let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
            let (load_cfg_opt, model_profile, context_size, has_mmproj, rt_version) = if is_cloud {
                let prof = crate::inference::ModelTuningProfile::default();
                (
                    None,
                    prof,
                    if raw_ctx > 0 { raw_ctx } else { 128_000 },
                    true,
                    "Cloud API".to_string(),
                )
            } else {
                let rt = installed_runtime
                    .expect("installed runtime is resolved before local inference");
                let (cfg, prof) = resolve_load_config_with_profile(
                    rt.binary_path,
                    &model_path,
                    if raw_ctx > 0 { Some(raw_ctx) } else { None },
                    opt_config_str(model_node, "mmprojPath"),
                );
                let ctx_sz = cfg.context_size;
                let mm = cfg.mmproj_path.is_some();
                (Some(cfg), prof, ctx_sz, mm, rt.version)
            };
            let temperature = config_f32(model_node, "temperature", model_profile.temperature);
            let top_p = Some(config_f32(model_node, "topP", model_profile.top_p));
            let max_tokens_raw = config_u64(model_node, "maxTokens", 0) as u32;
            let max_tokens = if max_tokens_raw > 0 {
                Some(max_tokens_raw)
            } else if !is_cloud && model_profile.max_tokens > 0 {
                Some(model_profile.max_tokens)
            } else {
                None
            };
            let min_p = Some(model_profile.min_p);
            let repeat_penalty = Some(model_profile.repeat_penalty);
            let seed = Some(model_profile.seed);
            let mut system_prompt = ctx.render_template(&config_str(
                node,
                "systemPrompt",
                "Eres un ingeniero de software experto.",
            ));
            let raw_max_steps = config_u64(node, "maxSteps", 0) as usize;
            let auto_steps = raw_max_steps == 0;
            let max_steps = if auto_steps { 10_000 } else { raw_max_steps };
            let mut enabled_tools = config_str_list(node, "tools");
            let isolated_mode = crate::tools::commands::isolated_tools_required();
            if isolated_mode {
                let allowed_dir = std::env::var_os("LOORS_ISOLATED_WORKSPACE")
                    .filter(|v| !v.is_empty())
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| {
                        "LOORS_ISOLATED_WORKSPACE is required in isolated workflow mode".to_string()
                    });
                let checked = allowed_dir.and_then(|allowed_path| {
                    let ws_canon = std::fs::canonicalize(&node_ws)
                        .map_err(|_| "Agent workspace directory is unavailable".to_string())?;
                    let allowed_canon = std::fs::canonicalize(&allowed_path)
                        .map_err(|_| "LOORS_ISOLATED_WORKSPACE is unavailable".to_string())?;
                    isolated_workflow_workspace(&ws_canon, &allowed_canon)
                });
                if let Err(err) = checked {
                    return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                }
                enabled_tools.retain(|tool| isolated_agent_tool_allowed(tool));
            }

            let mut toolbox = AgentToolbox::connect(
                node,
                graph,
                node_map,
                ctx,
                &node_ws,
                &enabled_tools,
                isolated_mode,
                &mut system_prompt,
                log,
            )
            .await;

            let model_short = if is_cloud {
                crate::inference::cloud::parse_cloud_model(&model_path)
                    .map(|(p, m)| format!("{p}/{m}"))
                    .unwrap_or_else(|| model_path.clone())
            } else {
                Path::new(&model_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&model_path)
                    .to_string()
            };

            let runtime_lease = if let Some(load_cfg) = load_cfg_opt {
                emit(EngineEvent::NodeStatus {
                    run_id: run_id.to_string(),
                    node_id: node.id.clone(),
                    status: NodeStatusKind::Running,
                    iteration: iter,
                    message: Some(format!("Loading {model_short}...")),
                });
                log(
                    iter,
                    LogStreamKind::System,
                    format!(
                        "Loading GGUF model '{}' in llama.cpp ({})...",
                        model_short, rt_version
                    ),
                );

                match llama.lease_for_request(load_cfg, Some(cancel)).await {
                    Ok(lease) => {
                        emit(EngineEvent::ModelState {
                            loaded: true,
                            model_name: Some(model_short.clone()),
                            context_size: Some(context_size),
                            cloud: false,
                        });
                        Some(lease)
                    }
                    Err(err) if err == "__CANCELLED__" => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Run stopped immediately by the user.".to_string(),
                        );
                    }
                    Err(err) => {
                        log(iter, LogStreamKind::Stderr, err.clone());
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                    }
                }
            } else {
                emit(EngineEvent::ModelState {
                    loaded: true,
                    model_name: Some(model_short.clone()),
                    context_size: Some(context_size),
                    cloud: true,
                });
                log(
                    iter,
                    LogStreamKind::System,
                    format!("Using cloud/API provider '{model_short}'..."),
                );
                None
            };

            let port = runtime_lease.as_ref().map(|lease| lease.port);
            let image_paths: Vec<String> = opt_config_str(node, "imagePath")
                .map(|raw| ctx.render_template(&raw))
                .and_then(|p| {
                    if isolated_mode {
                        crate::tools::resolve_safe_path(&node_ws, &p)
                            .ok()
                            .filter(|path| path.is_file())
                            .map(|path| path.to_string_lossy().into_owned())
                    } else {
                        resolve_image_path(&node_ws, &p)
                    }
                })
                .into_iter()
                .collect();
            if !image_paths.is_empty() {
                log(
                    iter,
                    LogStreamKind::System,
                    format!("Adjuntando imagen multimodal: {}", image_paths[0]),
                );
            }

            let mut messages = vec![
                ChatMessage {
                    role: "system".into(),
                    content: Some(system_prompt),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: Some(match opt_config_str(node, "promptTemplate") {
                        Some(template) => ctx.render_template(&template),
                        None => ctx.current_prompt.clone(),
                    }),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths,
                },
            ];

            let mut final_output = String::new();
            // Text of an answer without tools (prose, a report) that hit the output limit.
            let mut answer_so_far = String::new();
            let mut last_call_sig = String::new();
            let mut repeat_call_count: u32 = 0;
            let mut invalid_tool_args_retries: u32 = 0;

            let compact_budget = if port.is_some() {
                local_compaction_threshold(
                    context_size,
                    model_profile.compact_at_tokens,
                    max_tokens,
                )
            } else {
                compaction_threshold(context_size, model_profile.compact_at_tokens)
            };
            let tool_bytes = chat_tool_bytes(&toolbox.tool_defs);

            for step in 1..=max_steps {
                if cancel.load(Ordering::SeqCst) {
                    return NodeStepOutcome::Finish(
                        RunOutcomeKind::Cancelled,
                        "Cancelled during the Agent Node.".to_string(),
                    );
                }

                let step_tag = if auto_steps {
                    format!("step {step} (auto)")
                } else {
                    format!("step {step}/{max_steps}")
                };

                // Inject any live instructions sent by the user from the chat drawer
                for inst in drain_live_instructions(run_id) {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("💬 Live instruction from the user: {inst}"),
                    );
                    ctx.current_prompt =
                        format!("{}\n\n[User instruction]: {}", ctx.current_prompt, inst);
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(format!("[LIVE USER INSTRUCTION — HIGH PRIORITY]: {inst}")),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                }

                log(iter, LogStreamKind::System, format!("Agent {step_tag}..."));

                let mut req_messages = messages.clone();
                crate::agent_chat::context::deduplicate_file_reads(&mut req_messages);
                let compacted = if port.is_some() {
                    compact_local_agent_messages(&mut req_messages, tool_bytes, compact_budget)
                } else {
                    compact_agent_messages(&mut req_messages, tool_bytes, compact_budget)
                };
                if compacted {
                    if port.is_some() {
                        compact_local_agent_messages(&mut messages, tool_bytes, compact_budget);
                    } else {
                        compact_agent_messages(&mut messages, tool_bytes, compact_budget);
                    }
                    log(
                        iter,
                        LogStreamKind::System,
                        "Automatic context compaction applied to avoid exceeding ctx_size."
                            .to_string(),
                    );
                }

                let mut sink = TokenSink::new(run_id, &node.id, iter, &step_tag, emit, log);

                emit(EngineEvent::NodeStatus {
                    run_id: run_id.to_string(),
                    node_id: node.id.clone(),
                    status: NodeStatusKind::Running,
                    iteration: iter,
                    message: Some(format!("{step_tag}: pensando...")),
                });

                if let Err(outcome) = reserve_llm_call(ctx) {
                    return outcome;
                }

                let agent_req = ChatRequest {
                    messages: req_messages,
                    tools: toolbox.tool_defs.clone(),
                    temperature,
                    top_p,
                    max_tokens,
                    min_p,
                    repeat_penalty,
                    seed,
                    reasoning_effort: node_reasoning_effort(node),
                };
                let mut handle_tok = |is_thinking: bool, tok: &str| sink.push(is_thinking, tok);
                let chat_res = if let Some(p) = port {
                    let retry_req = agent_req.clone();
                    let first = llama
                        .chat_stream(p, agent_req, Some(cancel), &mut handle_tok)
                        .await;
                    match first {
                        Err(ref err)
                            if err.contains("Failed to parse tool call arguments as JSON") =>
                        {
                            let bumped_rp =
                                (retry_req.repeat_penalty.unwrap_or(1.0) + 0.10).clamp(1.08, 1.18);
                            let bumped_temp = retry_req.temperature.max(0.55);
                            log(
                                        iter,
                                        LogStreamKind::System,
                                        format!(
                                            "Tool call JSON truncated by a repetition loop; retrying automatically with repeat_penalty={bumped_rp:.2}, temperature={bumped_temp:.2}..."
                                        ),
                                    );
                            let mut adjusted = retry_req;
                            adjusted.repeat_penalty = Some(bumped_rp);
                            adjusted.temperature = bumped_temp;
                            if let Err(outcome) = reserve_llm_call(ctx) {
                                return outcome;
                            }
                            llama
                                .chat_stream(p, adjusted, Some(cancel), &mut handle_tok)
                                .await
                        }
                        other => other,
                    }
                } else {
                    crate::inference::cloud::chat_stream_cloud(
                        &model_path,
                        agent_req,
                        Some(cancel),
                        &mut handle_tok,
                    )
                    .await
                };
                let resp = match chat_res {
                    Ok(r) => r,
                    Err(err) if err == "__CANCELLED__" => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Run stopped immediately by the user.".to_string(),
                        );
                    }
                    Err(err)
                        if err.starts_with(crate::inference::INVALID_TOOL_ARGUMENTS)
                            && step < max_steps
                            && invalid_tool_args_retries < MAX_INVALID_TOOL_ARGS_RETRIES =>
                    {
                        // A call that breaks its own schema is the model's to correct, like any
                        // failed tool call; nothing from that response ran. Failing the whole run
                        // here would throw away every step already spent.
                        invalid_tool_args_retries += 1;
                        sink.finish();
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("{err}. Asking the model to resend the call ({invalid_tool_args_retries}/{MAX_INVALID_TOOL_ARGS_RETRIES})."),
                        );
                        messages.push(ChatMessage {
                            role: "user".into(),
                            content: Some(format!(
                                "{err}. No tool from that response was executed. Send the call again with arguments that follow the tool's schema."
                            )),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });
                        continue;
                    }
                    Err(err) => {
                        log(iter, LogStreamKind::Stderr, err.clone());
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                    }
                };

                sink.finish();

                let truncated = resp.finish_reason.as_deref() == Some("length");
                let mut effective_tool_calls = if truncated {
                    Vec::new()
                } else {
                    resp.tool_calls.clone()
                };
                if !truncated
                    && effective_tool_calls.is_empty()
                    && resp.content.contains("<tool_call>")
                {
                    let rescued = parse_inline_tool_calls(&resp.content);
                    if !rescued.is_empty() {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!(
                                "Auto-repair: recovered {} <tool_call> calls from text.",
                                rescued.len()
                            ),
                        );
                        effective_tool_calls = rescued;
                    }
                }

                if effective_tool_calls.is_empty() {
                    let truncated = truncated
                        || resp.content.trim().is_empty()
                        || matches!(
                            resp.finish_reason.as_deref(),
                            Some("tool_calls" | "function_call")
                        );
                    if truncated
                        && toolbox.tool_defs.is_empty()
                        && !resp.content.trim().is_empty()
                        && step < max_steps
                        && repeat_call_count < 3
                    {
                        repeat_call_count += 1;
                        answer_so_far.push_str(&resp.content);
                        log(
                            iter,
                            LogStreamKind::System,
                            "The answer reached the output limit; asking for the rest of it."
                                .into(),
                        );
                        messages.push(ChatMessage {
                            role: "assistant".into(),
                            content: Some(resp.content.clone()),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });
                        messages.push(ChatMessage {
                            role: "user".into(),
                            content: Some("Your answer was cut off at the output limit. Continue from the exact character where it stopped, without repeating or commenting anything; both parts will be joined as they are.".into()),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });
                        continue;
                    }
                    if truncated && step < max_steps && repeat_call_count < 3 {
                        repeat_call_count += 1;
                        log(
                                    iter,
                                    LogStreamKind::System,
                                    "The turn ended during the reasoning block (or at the output token limit); auto-continuing to complete the action or report...".to_string(),
                                );
                        if !resp.content.trim().is_empty() {
                            messages.push(ChatMessage {
                                role: "assistant".into(),
                                content: Some(resp.content.clone()),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: Vec::new(),
                            });
                        }
                        messages.push(ChatMessage {
                                    role: "user".into(),
                                    content: Some(
                                        "Your previous reply was cut off before emitting the tool call or the final report. Run the necessary tool now (e.g. read_file / write_file) or write the conclusion directly."
                                            .into(),
                                    ),
                                    tool_calls: None,
                                    tool_call_id: None,
                                    image_paths: Vec::new(),
                                });
                        continue;
                    }
                    if truncated {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Exhausted,
                            AGENT_NO_ANSWER.into(),
                        );
                    }
                    final_output = answer_so_far + &resp.content;
                    break;
                }

                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: if resp.content.is_empty() {
                        None
                    } else {
                        Some(resp.content.clone())
                    },
                    tool_calls: Some(effective_tool_calls.clone()),
                    tool_call_id: None,
                    image_paths: Vec::new(),
                });

                let step_sig: String = effective_tool_calls
                    .iter()
                    .map(|c| format!("{}:{}", c.function.name, c.function.arguments))
                    .collect::<Vec<_>>()
                    .join("|");

                let mut screenshot_to_attach: Option<String> = None;

                for tc in effective_tool_calls {
                    if !toolbox.tool_defs.iter().any(|tool| {
                        tool["function"]["name"].as_str() == Some(tc.function.name.as_str())
                    }) {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!("Tool disabled: {}", tc.function.name),
                        );
                        messages.push(ChatMessage {
                            role: "tool".into(),
                            content: Some(format!(
                                "The tool '{}' is not enabled for this node.",
                                tc.function.name
                            )),
                            tool_calls: None,
                            tool_call_id: Some(tc.id),
                            image_paths: Vec::new(),
                        });
                        continue;
                    }

                    emit(EngineEvent::NodeStatus {
                        run_id: run_id.to_string(),
                        node_id: node.id.clone(),
                        status: NodeStatusKind::Running,
                        iteration: iter,
                        message: Some(format!("Tool: {}", tc.function.name)),
                    });
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Tool call -> {}", tc.function.name),
                    );

                    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    let parsed_res = if tc.function.arguments.trim().is_empty() {
                        Ok(serde_json::json!({}))
                    } else {
                        serde_json::from_str::<serde_json::Value>(&tc.function.arguments)
                    };

                    let result = match parsed_res {
                                Err(parse_err) => ToolResult::failed(format!(
                                    "JSON syntax error in arguments for '{}': {parse_err}. Received: {}. Fix the JSON and retry.",
                                    tc.function.name,
                                    truncate(&tc.function.arguments, 240)
                                )),
                                Ok(parsed_args) if !parsed_args.is_object() => ToolResult::failed("Tool arguments must be a JSON object"),
                                Ok(parsed_args) => {
                                    toolbox
                                        .call(
                                            &tc.function.name,
                                            parsed_args,
                                            &node_ws,
                                            backend,
                                            has_mmproj,
                                            cancel,
                                            &mut screenshot_to_attach,
                                        )
                                        .await
                                }
                            };
                    log(
                        iter,
                        LogStreamKind::Stdout,
                        format!(
                            "Tool {}: {} ({} bytes)",
                            tc.function.name,
                            result.status.record_status(),
                            result.output.len()
                        ),
                    );
                    let result = result.into_model_message();
                    messages.push(ChatMessage {
                        role: "tool".into(),
                        content: Some(tool_output_excerpt(&result)),
                        tool_calls: None,
                        tool_call_id: Some(tc.id),
                        image_paths: Vec::new(),
                    });
                }

                if let Some(shot_path) = screenshot_to_attach {
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(
                            "[Current browser screenshot attached for VLM visual inspection]"
                                .into(),
                        ),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: vec![shot_path],
                    });
                }

                // Stall / repetitive tool-call detector (especially useful in Auto mode)
                if step_sig == last_call_sig {
                    repeat_call_count += 1;
                } else {
                    last_call_sig = step_sig;
                    repeat_call_count = 1;
                }
                if repeat_call_count >= 3 {
                    log(
                                iter,
                                LogStreamKind::System,
                                "Detector de atasco: llamada repetida 3 veces seguidas; indicando al agente cambiar de enfoque o concluir.".to_string(),
                            );
                    messages.push(ChatMessage {
                                role: "user".into(),
                                content: Some(
                                    "Engine notice: you have repeated exactly the same tool call 3 times in a row with no new results. Change file/approach or conclude your final report now without calling more tools."
                                        .into(),
                                ),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: Vec::new(),
                            });
                    repeat_call_count = 0;
                }
            }

            // If the agent spent all max_steps calling tools without producing a final text answer,
            // give it 1 final synthesis turn (without tools) so downstream nodes (e.g. LLM Judge) get a real summary.
            if final_output.trim().is_empty() && !cancel.load(Ordering::SeqCst) {
                log(
                    iter,
                    LogStreamKind::System,
                    "Tool step limit reached — generating final synthesis...".to_string(),
                );
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some("You have reached the tool-step limit. Do NOT emit <tool_call> tags or try to call functions; answer directly in clean Markdown summarising your concrete findings.".into()),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths: Vec::new(),
                });
                let synth_req = ChatRequest {
                    messages,
                    tools: Vec::new(),
                    temperature,
                    top_p,
                    max_tokens,
                    min_p,
                    repeat_penalty,
                    seed,
                    reasoning_effort: node_reasoning_effort(node),
                };
                match final_synthesis(synth_req, port, &model_path, llama, cancel, ctx, log).await {
                    Ok(text) => final_output = text,
                    Err(outcome) => return outcome,
                }
            }

            ctx.last_agent_output = final_output;
            return NodeStepOutcome::Continue("exec".to_string());
        } else {
            let msg = format!(
                        "GGUF model not found at '{}'. Select a valid GGUF model in the Model node (or scan your local models).",
                        model_path
                    );
            log(iter, LogStreamKind::Stderr, msg.clone());
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
        }
    } else {
        log(
                    iter,
                    LogStreamKind::System,
                    "The llama.cpp runtime is not installed yet (open 'Runtime' to download it) or no Model node is connected. Using MockAgent.".to_string(),
                );
    }

    log(
        iter,
        LogStreamKind::Agent,
        format!("Contexto recibido: {}", truncate(&ctx.current_prompt, 240)),
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    if cancel.load(Ordering::SeqCst) {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Cancelled during the Agent Node.".to_string(),
        );
    }
    let response = format!(
                "[MockAgent iter {}] Install llama.cpp in Runtime and point the Model node to a valid .gguf for real inference.",
                iter
            );
    ctx.last_agent_output = response.clone();
    log(iter, LogStreamKind::Agent, response);
    NodeStepOutcome::Continue("exec".to_string())
}
