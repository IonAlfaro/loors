use super::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_agent_node(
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
                let rt = installed_runtime.unwrap();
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

            // 1. Load connected Skill nodes (inject vs on_demand)
            let skill_nodes = if isolated_mode {
                Vec::new()
            } else {
                find_connected_nodes_by_handle(graph, node_map, &node.id, "skill_ref")
            };
            let mut on_demand_skills: HashMap<String, LoadedSkill> = HashMap::new();
            for sn in skill_nodes {
                let mode = config_str(sn, "mode", "inject");
                let skill_path = config_str(sn, "skillPath", "");
                let inline_body = config_str(sn, "inlineInstructions", "");
                let loaded = if !skill_path.trim().is_empty() && Path::new(&skill_path).exists() {
                    load_skill_file(Path::new(&skill_path)).ok()
                } else if !inline_body.trim().is_empty() {
                    Some(LoadedSkill {
                        name: sn.data.title.clone(),
                        description: config_str(sn, "description", "Skill inline"),
                        body: inline_body,
                        path: "inline".to_string(),
                    })
                } else {
                    None
                };

                if let Some(sk) = loaded {
                    if mode == "on_demand" {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Skill '{}' registered (on_demand).", sk.name),
                        );
                        system_prompt.push_str(&format!(
                                    "\n\n[Skill available on demand: '{}' — {} (use load_skill to read it)]",
                                    sk.name, sk.description
                                ));
                        on_demand_skills.insert(sk.name.clone(), sk);
                    } else {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Skill '{}' injected into the system prompt.", sk.name),
                        );
                        system_prompt
                            .push_str(&format!("\n\n### Skill: {}\n{}\n", sk.name, sk.body));
                    }
                }
            }

            // 2. Connect plugged MCP Server nodes (stdio JSON-RPC 2.0)
            let mcp_nodes = if isolated_mode {
                Vec::new()
            } else {
                find_connected_nodes_by_handle(graph, node_map, &node.id, "mcp_ref")
            };
            let mut mcp_sessions: Vec<McpSession> = Vec::new();
            let mut mcp_routes: HashMap<String, (usize, String)> = HashMap::new();
            let mut tool_defs = tool_definitions(&enabled_tools);

            if !on_demand_skills.is_empty() {
                tool_defs.push(serde_json::json!({
                            "type": "function",
                            "function": {
                                "name": "load_skill",
                                "description": "Loads the full instructions of an available skill on demand.",
                                "parameters": {
                                    "type": "object",
                                    "properties": {
                                        "name": { "type": "string", "description": "Nombre exacto de la skill" }
                                    },
                                    "required": ["name"]
                                }
                            }
                        }));
            }

            // Connected Knowledge / RAG nodes (via knowledge_ref handle)
            let knowledge_nodes = if isolated_mode {
                Vec::new()
            } else {
                find_connected_nodes_by_handle(graph, node_map, &node.id, "knowledge_ref")
            };
            let mut knowledge_index: Option<KnowledgeIndex> = None;
            let mut knowledge_max_chars: usize = 6000;
            let mut knowledge_top_k: usize = 5;
            let mut knowledge_ws = String::new();
            let mut knowledge_embedding_model = String::new();
            if let Some(kn) = knowledge_nodes.first() {
                let k_ws = effective_workspace(graph, node_map, kn, ctx);
                let k_sub = config_str(kn, "subpath", "");
                knowledge_top_k = config_u64(kn, "topK", 5) as usize;
                knowledge_max_chars = config_u64(kn, "maxChars", 6000) as usize;
                knowledge_ws = k_ws.clone();
                knowledge_embedding_model = config_str(kn, "embeddingModel", "");
                match build_or_update_index(&k_ws, &k_sub) {
                    Ok((idx, stats)) => {
                        log(
                                    iter,
                                    LogStreamKind::System,
                                    format!(
                                        "Knowledge / RAG connected ({} files, {} chunks, {} reindexed) -> search_knowledge and knowledge_tree tools active.",
                                        stats.total_files, stats.total_chunks, stats.reindexed_files
                                    ),
                                );
                        knowledge_index = Some(idx);
                        system_prompt.push_str(
                                    "\n\n[RAG knowledge base / tree connected]\nYou have `search_knowledge(query, top_k)` to find relevant fragments by BM25 and `knowledge_tree(path)` to see the compact map of files and symbols. Use them first to save context.",
                                );
                        tool_defs.push(serde_json::json!({
                                    "type": "function",
                                    "function": {
                                        "name": "search_knowledge",
                                        "description": "Finds relevant code or documentation fragments in the local RAG index (BM25).",
                                        "parameters": {
                                            "type": "object",
                                            "properties": {
                                                "query": { "type": "string", "description": "Technical query, symbol or concept to look for" },
                                                "top_k": { "type": "integer", "description": "Maximum number of fragments (default 5)" }
                                            },
                                            "required": ["query"]
                                        }
                                    }
                                }));
                        tool_defs.push(serde_json::json!({
                                    "type": "function",
                                    "function": {
                                        "name": "knowledge_tree",
                                        "description": "Returns the compact knowledge tree (main files and symbols) of the repository or a subfolder.",
                                        "parameters": {
                                            "type": "object",
                                            "properties": {
                                                "path": { "type": "string", "description": "Optional subfolder to filter the tree" }
                                            }
                                        }
                                    }
                                }));
                    }
                    Err(err) => {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!("Could not initialise Knowledge / RAG: {err}"),
                        );
                    }
                }
            }

            for mn in mcp_nodes {
                let mcp_cfg = mcp_config_from_node(mn);
                log(
                    iter,
                    LogStreamKind::System,
                    format!("Conectando servidor MCP '{}'...", mcp_cfg.name),
                );
                match McpSession::connect(&mcp_cfg, &node_ws).await {
                    Ok(mut session) => match session.list_tools(&mcp_cfg.allowed_tools).await {
                        Ok(tools) => {
                            let session_idx = mcp_sessions.len();
                            let count = tools.len();
                            for t in tools {
                                let prefixed =
                                    mcp_prefixed_tool_name(&session.server_name, &t.name);
                                if mcp_routes.contains_key(&prefixed)
                                    || tool_defs.iter().any(|d| {
                                        d["function"]["name"].as_str() == Some(prefixed.as_str())
                                    })
                                {
                                    continue;
                                }
                                tool_defs.push(serde_json::json!({
                                                "type": "function",
                                                "function": {
                                                    "name": prefixed,
                                                    "description": format!("[MCP:{}] {}", session.server_name, t.description),
                                                    "parameters": t.input_schema
                                                }
                                            }));
                                mcp_routes.insert(prefixed, (session_idx, t.name));
                            }
                            log(
                                iter,
                                LogStreamKind::System,
                                format!(
                                    "MCP '{}' conectado ({count} tools disponibles).",
                                    session.server_name
                                ),
                            );
                            mcp_sessions.push(session);
                        }
                        Err(err) => {
                            log(iter, LogStreamKind::Stderr, err);
                        }
                    },
                    Err(err) => {
                        log(iter, LogStreamKind::Stderr, err);
                    }
                }
            }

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
                    content: Some(ctx.current_prompt.clone()),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths,
                },
            ];

            let mut final_output = String::new();
            let mut last_call_sig = String::new();
            let mut repeat_call_count: u32 = 0;

            let compact_budget = if port.is_some() {
                local_compaction_threshold(
                    context_size,
                    model_profile.compact_at_tokens,
                    max_tokens,
                )
            } else {
                compaction_threshold(context_size, model_profile.compact_at_tokens)
            };
            let tool_bytes = chat_tool_bytes(&tool_defs);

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

                let mut token_line = String::new();
                let mut thinking_line = String::new();
                let mut notified_thinking = false;
                let mut notified_writing = false;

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
                    tools: tool_defs.clone(),
                    temperature,
                    top_p,
                    max_tokens,
                    min_p,
                    repeat_penalty,
                    seed,
                    reasoning_effort: opt_config_str(node, "reasoningEffort"),
                };
                let mut handle_tok = |is_thinking: bool, tok: &str| {
                    if is_thinking {
                        if !notified_thinking {
                            notified_thinking = true;
                            emit(EngineEvent::NodeStatus {
                                run_id: run_id.to_string(),
                                node_id: node.id.clone(),
                                status: NodeStatusKind::Running,
                                iteration: iter,
                                message: Some(format!("{step_tag}: razonando...")),
                            });
                        }
                        thinking_line.push_str(tok);
                        while let Some(nl) = thinking_line.find('\n') {
                            let line = thinking_line[..nl].trim_end().to_string();
                            thinking_line.drain(..=nl);
                            if !line.trim().is_empty() {
                                log(iter, LogStreamKind::Thinking, line);
                            }
                        }
                        if thinking_line.len() >= 140 {
                            if let Some(sp) = thinking_line.rfind(' ') {
                                let chunk = thinking_line[..sp].to_string();
                                thinking_line.drain(..=sp);
                                if !chunk.trim().is_empty() {
                                    log(iter, LogStreamKind::Thinking, chunk);
                                }
                            }
                        }
                    } else {
                        if !notified_writing {
                            notified_writing = true;
                            emit(EngineEvent::NodeStatus {
                                run_id: run_id.to_string(),
                                node_id: node.id.clone(),
                                status: NodeStatusKind::Running,
                                iteration: iter,
                                message: Some(format!("{step_tag}: escribiendo...")),
                            });
                        }
                        token_line.push_str(tok);
                        while let Some(nl) = token_line.find('\n') {
                            let line = token_line[..nl].trim_end().to_string();
                            token_line.drain(..=nl);
                            if !line.trim().is_empty() {
                                log(iter, LogStreamKind::Agent, line);
                            }
                        }
                        if token_line.len() >= 140 {
                            if let Some(sp) = token_line.rfind(' ') {
                                let chunk = token_line[..sp].to_string();
                                token_line.drain(..=sp);
                                if !chunk.trim().is_empty() {
                                    log(iter, LogStreamKind::Agent, chunk);
                                }
                            }
                        }
                    }
                };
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
                    Err(err) => {
                        log(iter, LogStreamKind::Stderr, err.clone());
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                    }
                };

                if !thinking_line.trim().is_empty() {
                    log(
                        iter,
                        LogStreamKind::Thinking,
                        thinking_line.trim().to_string(),
                    );
                }
                if !token_line.trim().is_empty() {
                    log(iter, LogStreamKind::Agent, token_line.trim().to_string());
                }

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
                            "The agent exhausted its retries without a complete response.".into(),
                        );
                    }
                    final_output = resp.content;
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
                    if !tool_defs.iter().any(|tool| {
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
                                    if tc.function.name == "load_skill" {
                                        let name = parsed_args
                                            .get("name")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        on_demand_skills
                                            .get(name)
                                            .map(|s| ToolResult::success(format!("# Skill: {}\n{}", s.name, s.body)))
                                            .unwrap_or_else(|| ToolResult::failed(format!("Skill '{name}' not found.")))
                                    } else if tc.function.name == "search_knowledge" {
                                        if let Some(idx) = &knowledge_index {
                                            let q = parsed_args
                                                .get("query")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            let k = parsed_args
                                                .get("top_k")
                                                .and_then(|v| v.as_u64())
                                                .map(|v| v as usize)
                                                .unwrap_or(knowledge_top_k);
                                            let llama_bin = find_installed_binary(backend.clone()).map(|r| PathBuf::from(r.binary_path));
                                            let (query_vec, vectors) = crate::knowledge::knowledge_vectors(
                                                idx, &knowledge_ws, q, &knowledge_embedding_model, llama_bin.as_deref(),
                                            ).await;
                                            let out_text = crate::knowledge::search_hybrid_with_vectors(
                                                idx, q, k, knowledge_max_chars, query_vec.as_deref(), vectors.as_ref(),
                                            );
                                            ToolResult::success(out_text)
                                        } else {
                                            ToolResult::failed("No Knowledge / RAG index is connected.")
                                        }
                                    } else if tc.function.name == "knowledge_tree" {
                                        if let Some(idx) = &knowledge_index {
                                            let sub = parsed_args.get("path").and_then(|v| v.as_str());
                                            ToolResult::success(build_knowledge_tree(idx, sub, knowledge_max_chars))
                                        } else {
                                            ToolResult::failed("No Knowledge / RAG index is connected.")
                                        }
                                    } else if let Some((idx, orig_name)) = mcp_routes.get(&tc.function.name)
                                    {
                                        match mcp_sessions[*idx].call_tool(orig_name, parsed_args).await {
                                            Ok(out) => ToolResult::success(out),
                                            Err(err) => ToolResult::failed(format!("Error MCP: {err}")),
                                        }
                                    } else {
                                        let out = execute_tool_result_cancellable(&node_ws, &tc.function.name, &parsed_args, Some(cancel)).await;
                                        if tc.function.name == "browser_action" && has_mmproj && out.status == ToolStatus::Success {
                                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out.output) {
                                                if let Some(shot) = v.get("screenshot").and_then(|s| s.as_str()) {
                                                    if Path::new(shot).exists() {
                                                        screenshot_to_attach = Some(shot.to_string());
                                                    }
                                                }
                                            }
                                        }
                                        out
                                    }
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
                        content: Some(truncate(&result, 8000)),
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
                    reasoning_effort: opt_config_str(node, "reasoningEffort"),
                };
                if let Err(outcome) = reserve_llm_call(ctx) {
                    return outcome;
                }
                let synth_res = if let Some(p) = port {
                    llama
                        .chat_stream(p, synth_req, Some(cancel), |_, _| {})
                        .await
                } else {
                    crate::inference::cloud::chat_stream_cloud(
                        &model_path,
                        synth_req,
                        Some(cancel),
                        |_, _| {},
                    )
                    .await
                };
                match synth_res {
                    Ok(resp) if resp.finish_reason.as_deref() == Some("length") => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Exhausted,
                            AGENT_SYNTHESIS_TRUNCATED.into(),
                        );
                    }
                    Ok(resp)
                        if !resp.content.trim().is_empty()
                            && resp.tool_calls.is_empty()
                            && !matches!(
                                resp.finish_reason.as_deref(),
                                Some("tool_calls" | "function_call")
                            ) =>
                    {
                        final_output = resp.content;
                        log(iter, LogStreamKind::Agent, truncate(&final_output, 800));
                    }
                    Ok(_) => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Failed,
                            "Final synthesis is invalid or empty.".into(),
                        )
                    }
                    Err(err) if err == "__CANCELLED__" => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Final synthesis cancelled.".into(),
                        )
                    }
                    Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
                }
            }

            ctx.last_agent_output = final_output;
            return NodeStepOutcome::Continue("exec".to_string());
        } else {
            let msg = format!(
                        "GGUF model not found at '{}'. Select a valid GGUF model in the Local Model node (or scan your local models).",
                        model_path
                    );
            log(iter, LogStreamKind::Stderr, msg.clone());
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
        }
    } else {
        log(
                    iter,
                    LogStreamKind::System,
                    "The llama.cpp runtime is not installed yet (open 'Runtime' to download it) or no Local Model is connected. Using MockAgent.".to_string(),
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
                "[MockAgent iter {}] Install llama.cpp in Runtime and point the Local Model node to a valid .gguf for real inference.",
                iter
            );
    ctx.last_agent_output = response.clone();
    log(iter, LogStreamKind::Agent, response);
    NodeStepOutcome::Continue("exec".to_string())
}
