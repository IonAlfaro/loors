use super::*;

pub(in super::super) async fn rpc_group_1(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "detect_hardware" => {
            let profile = tokio::task::spawn_blocking(detect_hardware_profile)
                .await
                .map_err(|e| format!("Hardware probe failed: {e}"))?;
            Ok(json!(profile))
        }
        "get_runtime_status" => Ok(json!(get_runtime_status())),
        "check_runtime_updates" => Ok(json!(
            check_runtime_updates(get_str(args, &["locale"]) == "es").await?
        )),
        "install_runtime" => {
            let backend = parse_backend(args);
            let st = state.clone();
            let _transcriptions = inference::transcription::hold_transcriptions().await;
            let info = install_runtime(backend, get_str(args, &["locale"]) == "es", move |p| {
                st.emit_event("loors://runtime-download", p);
            })
            .await?;
            Ok(json!(info))
        }
        "uninstall_runtime" => {
            let backend = parse_backend(args);
            let _transcriptions = inference::transcription::hold_transcriptions().await;
            uninstall_runtime(backend, get_str(args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "set_custom_runtime_binary" => {
            let path = get_str(args, &["path"]);
            save_custom_runtime_path(&path, get_str(args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "scan_local_models" => Ok(json!(crate::scan_local_models_sync())),
        "speech_status" => {
            let status = tokio::task::spawn_blocking(inference::transcription::speech_status)
                .await
                .map_err(|e| format!("speech_status worker failed: {e}"))?;
            Ok(json!(status))
        }
        "transcribe_audio" => {
            let audio = get_str(args, &["audioBase64", "audio_base64"]);
            let id = get_str(args, &["id"]);
            Ok(json!(
                inference::transcription::transcribe_base64_wav(&audio, &id).await?
            ))
        }
        "cancel_transcription" => {
            inference::transcription::cancel_transcription(&get_str(args, &["id"]));
            Ok(json!(null))
        }
        "search_hf_models" => {
            let query = get_str(args, &["query"]);
            let sort = get_opt_str(args, &["sort"]);
            let repos = search_hf_models(&query, sort.as_deref()).await?;
            Ok(json!(repos))
        }
        "list_hf_gguf_files" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let files = list_hf_gguf_files(&repo_id).await?;
            Ok(json!(files))
        }
        "download_hf_model" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            let st = state.clone();
            let revision = match args.get("revision") {
                None | Some(Value::Null) => None,
                Some(Value::String(sha)) => Some(sha.as_str()),
                Some(_) => return Err("Invalid Hugging Face revision".into()),
            };
            let path =
                run_managed_download(&state.downloads, &repo_id, &filename, revision, move |p| {
                    st.emit_event("loors://model-download", p);
                })
                .await?;
            Ok(json!(path))
        }
        "cancel_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            Ok(json!(state.downloads.cancel(&repo_id, &filename)))
        }
        "pause_model_download" | "resume_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            Ok(json!(state.downloads.set_paused(
                &repo_id,
                &filename,
                cmd == "pause_model_download"
            )))
        }
        "list_active_model_downloads" => Ok(json!(state.downloads.list_active())),
        "list_pending_model_downloads" => Ok(json!(state.downloads.list_pending())),
        "forget_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            state.downloads.forget(&repo_id, &filename);
            Ok(json!(null))
        }
        "model_partial_stats" => {
            let stats = tokio::task::spawn_blocking(|| crate::models::manage_model_partials(None))
                .await
                .map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "clear_model_partials" => {
            let expected: crate::models::PartialDownloadStats =
                serde_json::from_value(args.get("expected").cloned().unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())?;
            let stats = tokio::task::spawn_blocking(move || {
                crate::models::manage_model_partials(Some(expected))
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "delete_local_model" => {
            let model_path = get_str(args, &["path", "modelPath", "model_path"]);
            // Shared: only clearing partial downloads is exclusive; this model's own use lock protects it.
            let _operation = crate::MODEL_FILE_OPERATIONS.try_read().map_err(|_| {
                "Cannot delete a model while partial downloads are being cleared".to_string()
            })?;
            let _filesystem_operations = crate::models::lock_model_operations(false)?;
            let targets = crate::local_model_delete_targets(&model_path)?;
            let _model_use = crate::models::lock_model_use(
                targets.first().ok_or("No GGUF files to delete")?, true)
                .map_err(|e| format!("This model is being downloaded or used; cancel the download or unload it first. ({e})"))?;
            for target in targets {
                fs::remove_file(&target)
                    .map_err(|e| format!("Failed to delete {}: {e}", target.display()))?;
            }
            Ok(json!(null))
        }
        "unload_model" => {
            state.engine.llama.shutdown().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: false,
                    model_name: None,
                    context_size: None,
                    cloud: false,
                },
            );
            Ok(json!(null))
        }
        "runtime_memory_sample" => Ok(json!(state.engine.llama.runtime_memory_sample().await)),
        "estimate_model_memory" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let cache_k = get_str(args, &["cacheTypeK", "cache_type_k"]);
            let cache_v = get_str(args, &["cacheTypeV", "cache_type_v"]);
            let estimate = tokio::task::spawn_blocking(move || {
                inference::estimate_model_memory(&model_path, &cache_k, &cache_v)
            })
            .await
            .map_err(|e| e.to_string())?;
            Ok(json!(estimate))
        }
        "get_model_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let agent_mode = args
                .get("agentMode")
                .or_else(|| args.get("agent_mode"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!(inference::load_model_profile_for_ui(
                &model_path,
                agent_mode
            )))
        }
        "save_model_tuning_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let profile: inference::ModelTuningProfile =
                serde_json::from_value(args.get("profile").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid profile: {e}"))?;
            inference::save_model_profile(&model_path, &profile)?;
            Ok(json!(null))
        }
        "reload_model_with_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let backend = parse_backend(args);
            let profile: inference::ModelTuningProfile =
                serde_json::from_value(args.get("profile").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid profile: {e}"))?;
            let rt = crate::runtime::find_installed_binary(backend)
                .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
            inference::llama_cpp::validate_model_files(
                &model_path,
                inference::selected_projector(&profile.mmproj_path, &model_path).as_deref(),
            )?;
            let (cfg, normalized) = inference::resolve_load_config_from_profile(
                rt.binary_path,
                &model_path,
                profile,
                None,
                None,
            );
            let result = state.engine.llama.reload(cfg).await;
            let active = state.engine.llama.active_model().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: active.is_some(),
                    model_name: active.as_ref().map(|(name, _)| name.clone()),
                    context_size: active.as_ref().map(|(_, ctx)| *ctx),
                    cloud: false,
                },
            );
            result?;
            inference::save_model_profile(&model_path, &normalized)
                .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))?;
            Ok(json!(null))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

pub(in super::super) async fn rpc_group_2(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "get_cloud_providers" => Ok(json!(public_cloud_providers())),
        "save_cloud_providers" => {
            let providers: Vec<inference::cloud::CloudProviderConfig> =
                serde_json::from_value(args.get("providers").cloned().unwrap_or(json!([])))
                    .map_err(|e| format!("Invalid providers: {e}"))?;
            inference::cloud::save_public_cloud_providers(&providers)?;
            Ok(json!(null))
        }
        "fetch_cloud_provider_models" => {
            let provider: inference::cloud::CloudProviderConfig =
                serde_json::from_value(args.get("provider").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid provider: {e}"))?;
            let models = inference::cloud::fetch_public_provider_models(provider).await?;
            Ok(json!(models))
        }
        "get_mcp_servers" => Ok(json!(public_mcp_servers())),
        "save_mcp_servers" => {
            let servers: Vec<SavedMcpServer> =
                serde_json::from_value(args.get("servers").cloned().unwrap_or(json!([])))
                    .map_err(|_| "Invalid MCP servers configuration")?;
            crate::mcp::save_public_mcp_servers(&servers)?;
            Ok(json!(null))
        }
        "test_mcp_server" => {
            let config: McpServerConfig =
                serde_json::from_value(args.get("config").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid MCP config: {e}"))?;
            let workspace = get_str(args, &["workspace"]);
            let tools = crate::mcp::probe_public_mcp_server(config, workspace).await?;
            Ok(json!(tools))
        }
        "list_saved_workflows" => Ok(json!(crate::list_saved_workflows_blocking())),
        "save_workflow_to_library" => {
            let name = get_str(args, &["name"]);
            let content = get_str(args, &["content"]);
            let create_only = args.get("createOnly").and_then(Value::as_bool);
            let path = crate::save_workflow_to_library_blocking(name, content, create_only)?;
            Ok(json!(path))
        }
        "load_workflow_from_library" => {
            let path = get_str(args, &["path"]);
            let content = crate::load_workflow_from_library_blocking(path)?;
            Ok(json!(content))
        }
        "delete_workflow_from_library" => {
            let path = get_str(args, &["path"]);
            crate::delete_workflow_from_library_blocking(path)?;
            Ok(json!(null))
        }
        "list_custom_nodes" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(list_custom_nodes(&workspace)))
        }
        "save_custom_node" => {
            let def: CustomNodeDef =
                serde_json::from_value(args.get("def").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid custom node: {e}"))?;
            Ok(json!(save_custom_node(def)?))
        }
        "delete_custom_node" => {
            let id = get_str(args, &["id"]);
            delete_custom_node(&id)?;
            Ok(json!(null))
        }
        "list_skills" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(discover_skills(&workspace)))
        }
        "get_workspace_diff" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(capture_git_diff(&workspace).await))
        }
        "list_published_workflows" => Ok(json!(crate::operator::list_published())),
        "list_run_artifacts" => {
            let run_id = get_str(args, &["runId", "run_id"]);
            Ok(json!(crate::engine::artifacts::list(
                &crate::engine::artifacts::base(),
                &run_id
            )))
        }
        "launch_published_workflow" => {
            let name = get_str(args, &["name"]);
            let graph =
                crate::operator::launch_graph(&name, args.get("inputs").unwrap_or(&Value::Null))?;
            // Each launch has a tab of its own: starting a run cancels the previous one on the same tab.
            let tab = format!(
                "operator-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let started = json!({
                "graph": graph,
                "tabId": tab,
                "backend": args.get("backend").cloned().unwrap_or(Value::Null),
                "__principal": args.get("__principal").cloned().unwrap_or(Value::Null),
            });
            // The graph comes from the server's library, so it may be started with the engine's own rights.
            let run_id = Box::pin(dispatch_rpc_as(
                state.clone(),
                RpcAccess::Full,
                "start_workflow",
                started,
            ))
            .await?;
            Ok(json!({ "runId": run_id, "workflow": name }))
        }
        "start_workflow" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let start_node_id = get_opt_str(args, &["startNodeId", "start_node_id"]);
            let tab_id =
                get_opt_str(args, &["tabId", "tab_id"]).unwrap_or_else(|| "default".to_string());
            let emit_tid = tab_id.clone();
            let st = state.clone();
            let run_id = state.engine.start_run_in_tab(
                Some(tab_id),
                graph,
                backend,
                start_node_id,
                move |ev| {
                    let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("tabId".to_string(), json!(emit_tid));
                    }
                    st.emit_event("loors://engine-event", val);
                },
            )?;
            crate::runstore::run_started_by(
                &run_id,
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local"),
            );
            Ok(json!(run_id))
        }
        "stop_workflow" => {
            let tab_id = get_opt_str(args, &["tabId", "tab_id"]);
            let _ = state.engine.stop_run_for(tab_id.as_deref());
            Ok(json!(null))
        }
        "send_agent_instruction" => {
            let text = get_str(args, &["instruction", "text"]);
            if !text.trim().is_empty() {
                push_live_instruction(text.trim().to_string())?;
            }
            Ok(json!(null))
        }
        "resolve_human_gate" => {
            let mut decision: HumanDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid decision: {e}"))?;
            // Set by the HTTP layer from the verified token; clients cannot supply it.
            decision.channel = Some(
                args.get("__channel")
                    .and_then(Value::as_str)
                    .unwrap_or("api")
                    .to_string(),
            );
            decision.decided_by = Some(
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_string(),
            );
            let tab_id = get_opt_str(args, &["tabId", "tab_id"]);
            let request_id = decision.request_id.clone();
            if !decision.approved {
                decision.data = None;
            }
            crate::engine::gate_form::authorize_decision(&decision)?;
            // The decision is stored first, so it survives a restart and the first answer wins. A run
            // that is waiting in this process is woken up right away; any other picks it up from the history.
            let stored = crate::runstore::with_current(|store| -> Result<Option<bool>, String> {
                match store.get_gate(&request_id)? {
                    None => Ok(None),
                    Some(_) => store
                        .decide_gate_with_data(
                            &request_id,
                            decision.approved,
                            decision.feedback.as_deref(),
                            decision.channel.as_deref(),
                            decision.decided_by.as_deref(),
                            decision.data.as_ref(),
                        )
                        .map(Some),
                }
            })
            .transpose()?
            .flatten();
            match stored {
                Some(false) => {
                    return Err("This Human Gate was already decided or is closed.".into())
                }
                Some(true) => {
                    let _ = state
                        .engine
                        .resolve_human_gate_for(tab_id.as_deref(), decision);
                }
                None => state
                    .engine
                    .resolve_human_gate_for(tab_id.as_deref(), decision)?,
            }
            state.forget_pending_gate(&request_id);
            Ok(json!(null))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

pub(in super::super) async fn rpc_group_3(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "list_pending_gates" => Ok(json!(state.list_pending_gates())),
        "get_engine_busy_state" => Ok(json!({
            "harnessRunning": state.engine.is_running(),
            "agentRunning": state.agent.is_running(),
        })),
        "list_agent_sessions" => {
            let sessions = tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
                .await
                .map_err(|_| "Session listing worker failed".to_string())??;
            Ok(json!(sessions))
        }
        "load_agent_session" => {
            let id = get_str(args, &["id"]);
            Ok(json!(load_session_in(&sessions_dir(), &id)?))
        }
        "save_agent_session" => {
            let mut session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let id = session.id.clone();
            state
                .agent
                .with_idle_session(&id, || save_session_in(&sessions_dir(), &mut session))?;
            Ok(json!(session))
        }
        "delete_agent_session" => {
            let id = get_str(args, &["id"]);
            state
                .agent
                .with_idle_session(&id, || delete_session_in(&sessions_dir(), &id))?;
            Ok(json!(null))
        }
        "recover_agent_session" => {
            let id = get_str(args, &["id"]);
            let recovered = state
                .agent
                .with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))?;
            Ok(json!(recovered))
        }
        "run_agent_turn" => {
            let session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let user_prompt = get_str(args, &["userPrompt", "user_prompt"]);
            let backend = parse_backend(args);
            let override_ctx = args
                .get("overrideCtx")
                .or_else(|| args.get("override_ctx"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let attachments: Vec<String> = args
                .get("attachments")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let turn_id = get_opt_str(args, &["turnId", "turn_id"]);
            let retry_message_id = get_opt_str(args, &["retryMessageId", "retry_message_id"]);
            let locale_es = get_str(args, &["locale"]) == "es";

            let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
            let override_ctx = match args.get("slotContext").and_then(Value::as_u64) {
                Some(tokens) if !is_cloud => {
                    let profile = inference::load_model_profile(&session.model_path);
                    Some(
                        u32::try_from(tokens)
                            .ok()
                            .and_then(|tokens| tokens.checked_mul(profile.agent_parallelism.max(1)))
                            .ok_or("Requested context is too large for the shared agent runtime")?,
                    )
                }
                _ => override_ctx,
            };
            let binary_path = if is_cloud {
                let model_short = inference::cloud::parse_cloud_model(&session.model_path)
                    .map(|(p, m)| format!("{p}/{m}"))
                    .unwrap_or_else(|| session.model_path.clone());
                state.emit_event(
                    "loors://engine-event",
                    EngineEvent::ModelState {
                        loaded: true,
                        model_name: Some(model_short),
                        context_size: Some(128_000),
                        cloud: true,
                    },
                );
                String::new()
            } else {
                let rt = crate::runtime::find_installed_binary(backend)
                    .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
                rt.binary_path
            };

            let st = state.clone();
            let updated = run_agent_turn_with_retry(
                &state.engine.llama,
                binary_path,
                &state.agent,
                session,
                user_prompt,
                override_ctx,
                attachments,
                retry_message_id,
                locale_es,
                move |ev| {
                    if let Ok(mut payload) = serde_json::to_value(ev) {
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("turn_id".into(), json!(turn_id));
                        }
                        st.emit_event("loors://agent-chat-event", payload);
                    }
                },
            )
            .await?;
            Ok(json!(updated))
        }
        "stop_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .stop_turn((!id.is_empty()).then_some(id.as_str()));
            if !id.is_empty() {
                crate::tools::stop_session_bg_tasks(&id);
            }
            Ok(json!(null))
        }
        "list_bg_tasks" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            Ok(json!(crate::tools::list_bg_tasks(&id)))
        }
        "stop_bg_task" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let task = get_str(args, &["taskId", "task_id"]);
            crate::tools::kill_bg_task(&id, &task);
            Ok(json!(null))
        }
        "dismiss_bg_tasks" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let task = get_str(args, &["taskId", "task_id"]);
            crate::tools::dismiss_bg_tasks(&id, (!task.is_empty()).then_some(task.as_str()));
            Ok(json!(null))
        }
        "take_bg_notices" => Ok(json!(crate::tools::take_bg_notices(None))),
        "steer_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let text = get_str(args, &["text"]);
            Ok(json!(state.agent.steer_turn(&id, message_id, text)?))
        }
        "unsteer_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            Ok(json!(state.agent.unsteer_turn(&id, &message_id)))
        }
        "pending_agent_request" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            Ok(json!(state.agent.pending_request(&id)))
        }
        "resolve_agent_permission" => {
            let decision: PermissionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid permission decision: {e}"))?;
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .resolve_permission((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "resolve_agent_question" => {
            let decision: QuestionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid question decision: {e}"))?;
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .resolve_question((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "undo_agent_tool_call" => {
            let session_id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let call_id = get_str(args, &["callId", "call_id"]);
            let updated = state.agent.with_idle_session(&session_id, || {
                undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
            })?;
            Ok(json!(updated))
        }
        "read_workspace_memory_files" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(read_workspace_memory_files(&workspace)))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
