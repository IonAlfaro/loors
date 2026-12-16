use super::*;

pub(in super::super) async fn rpc_group_4(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "clear_workspace_memory_file" => {
            let workspace = get_str(args, &["workspace"]);
            let rel_path = get_str(args, &["relPath", "rel_path"]);
            clear_workspace_memory_file(&workspace, &rel_path)?;
            Ok(json!(null))
        }
        "find_workspace_files" => {
            let workspace = get_str(args, &["workspace"]);
            let query = get_str(args, &["query"]);
            Ok(json!(crate::find_workspace_files(workspace, query).await?))
        }
        "read_workspace_file_preview" => {
            let workspace = get_str(args, &["workspace"]);
            let rel_path = get_str(args, &["relPath", "rel_path"]);
            Ok(json!(
                crate::read_workspace_file_preview(workspace, rel_path).await?
            ))
        }
        "read_generated_document" => {
            let session_id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let call_id = get_str(args, &["callId", "call_id"]);
            Ok(json!(
                crate::read_generated_document(session_id, message_id, call_id).await?
            ))
        }
        "read_screenshot_base64" => {
            let path = get_str(args, &["path"]);
            Ok(json!(crate::read_screenshot_base64_blocking(path)?))
        }
        "browser_interact" => {
            let req: BrowserInteractRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or_else(|| args.clone()),
            )
            .map_err(|e| format!("Invalid browser request: {e}"))?;
            Ok(json!(browser_interact(req).await?))
        }
        "get_architect_skill_info" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(ensure_and_load_architect_skill(&workspace).1))
        }
        "stop_architect_chat" => {
            state.architect.stop_turn();
            Ok(json!(null))
        }
        "architect_chat" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let is_cloud = inference::cloud::is_cloud_model(&model_path);
            let backend = parse_backend(args);
            let context_size = args
                .get("contextSize")
                .or_else(|| args.get("context_size"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let reasoning_effort = get_opt_str(args, &["reasoningEffort", "reasoning_effort"]);
            let messages: Vec<ArchitectMessageInput> =
                serde_json::from_value(args.get("messages").cloned().unwrap_or(json!([])))
                    .map_err(|e| format!("Invalid messages: {e}"))?;
            let current_graph_json = get_str(args, &["currentGraphJson", "current_graph_json"]);

            let turn = state.architect.start_guard();
            let cancel = &turn.cancel;
            let (port, has_mmproj, cloud_opt, _runtime_lease) = if is_cloud {
                (0u16, true, Some(model_path.as_str()), None)
            } else {
                let rt = crate::runtime::find_installed_binary(backend)
                    .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
                let (cfg, _) = inference::resolve_load_config_with_profile(
                    rt.binary_path,
                    &model_path,
                    context_size,
                    None,
                );
                let has_mm = cfg.mmproj_path.is_some();
                let lease = state
                    .engine
                    .llama
                    .lease_for_request(cfg, Some(cancel))
                    .await?;
                (lease.port, has_mm, None, Some(lease))
            };

            let st = state.clone();
            let reply = run_architect_chat(
                &state.engine.llama,
                cloud_opt,
                port,
                has_mmproj,
                reasoning_effort,
                messages,
                current_graph_json,
                Some(cancel),
                move |ev| {
                    st.emit_event("loors://architect-event", ev);
                },
            )
            .await;
            Ok(json!(reply?))
        }
        "get_shell_isolation" => Ok(crate::get_shell_isolation_blocking()),
        "set_shell_isolation" => {
            let mode: crate::tools::commands::ShellIsolation =
                serde_json::from_value(args.get("mode").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid shell isolation mode: {e}"))?;
            crate::tools::commands::save_shell_isolation(mode)?;
            Ok(json!(null))
        }
        "get_run_usage" => {
            let run_id = get_str(args, &["runId", "run_id"]);
            crate::runstore::with_current(|store| store.run_usage(&run_id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
        }
        "get_usage_summary" => {
            let since = args.get("sinceMs").and_then(Value::as_u64).unwrap_or(0);
            let until = args
                .get("untilMs")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX);
            let group = get_str(args, &["groupBy", "group_by"]);
            crate::runstore::with_current(|store| store.usage_summary(since, until, &group))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "list_budgets" => crate::runstore::with_current(|store| store.list_budgets())
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows)),
        "set_budget" => {
            let scope = get_str(args, &["scope"]);
            let period = get_str(args, &["period"]);
            let limit_usd = args.get("limitUsd").and_then(Value::as_f64).unwrap_or(0.0);
            if !limit_usd.is_finite() || limit_usd <= 0.0 {
                return Err("limitUsd must be a number greater than 0".into());
            }
            let alert_pct = args
                .get("alertPct")
                .and_then(Value::as_u64)
                .unwrap_or(80)
                .min(100) as u32;
            let limit_microusd = (limit_usd * 1_000_000.0).round() as u64;
            let id = crate::runstore::with_current(|store| {
                store.set_budget(&scope, &period, limit_microusd, alert_pct)
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            Ok(json!({ "id": id }))
        }
        "list_connections" => crate::connections::list_status()
            .await
            .map(|rows| json!(rows)),
        "save_connection" => {
            let connection: crate::connections::Connection = serde_json::from_value(
                args.get("connection")
                    .cloned()
                    .ok_or("save_connection needs a connection")?,
            )
            .map_err(|e| format!("Invalid connection: {e}"))?;
            crate::connections::save_connection(connection).map(|saved| json!(saved))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

pub(in super::super) async fn rpc_group_5(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "delete_connection" => {
            let id = get_str(args, &["id"]);
            if crate::connections::delete_connection(&id)? {
                Ok(json!({ "id": id }))
            } else {
                Err("No such connection.".into())
            }
        }
        "authorize_connection_start" => {
            crate::connections::authorize_start(&get_str(args, &["id"]))
                .await
                .map(|d| json!(d))
        }
        "authorize_connection_poll" => crate::connections::authorize_poll(&get_str(args, &["id"]))
            .await
            .map(|p| json!(p)),
        "delete_budget" => {
            let id = args
                .get("id")
                .and_then(Value::as_i64)
                .ok_or("delete_budget needs a numeric id")?;
            let removed = crate::runstore::with_current(|store| store.delete_budget(id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if removed {
                Ok(json!({ "id": id }))
            } else {
                Err("No such budget.".into())
            }
        }
        "list_trigger_events" => {
            let num = |key: &str, default: u64| {
                args.get(key).and_then(Value::as_u64).unwrap_or(default) as usize
            };
            let service = get_opt_str(args, &["serviceId", "service_id"]);
            let status = get_opt_str(args, &["status"]);
            let (limit, offset) = (num("limit", 50), num("offset", 0));
            crate::runstore::with_current(|store| {
                store.list_trigger_events(service.as_deref(), status.as_deref(), limit, offset)
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows))
        }
        "retry_trigger_event" | "discard_trigger_event" => {
            let id = get_str(args, &["eventId", "event_id"]);
            if id.is_empty() {
                return Err(format!("{cmd} needs an eventId"));
            }
            let changed = crate::runstore::with_current(|store| {
                if cmd == "retry_trigger_event" {
                    store.retry_trigger_event(&id)
                } else {
                    store.discard_trigger_event(&id)
                }
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if changed {
                Ok(json!({ "eventId": id }))
            } else {
                Err("The event does not exist or is not in a state that allows this.".into())
            }
        }
        "resume_run" | "replay_run" => {
            use crate::engine::resume::{resume_run, ResumePolicy, ResumeReport};
            let run_id = get_str(args, &["runId", "run_id"]);
            if run_id.is_empty() {
                return Err("resume_run needs a runId".into());
            }
            let policy = if args.get("force").and_then(Value::as_bool).unwrap_or(false) {
                ResumePolicy::All
            } else {
                ResumePolicy::Safe
            };
            let backend = parse_backend(args);
            let st = state.clone();
            let sink_state = state.clone();
            let sink: crate::engine::resume::ResumeSink = Arc::new(move |tab: &str, ev| {
                let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("tabId".to_string(), json!(tab));
                }
                sink_state.emit_event("loors://engine-event", val);
            });
            let report = tokio::task::spawn_blocking(move || {
                crate::runstore::with_current(|store| {
                    resume_run(store, &st.engine, backend, &run_id, policy, &sink, true)
                })
            })
            .await
            .map_err(|e| format!("Resume failed: {e}"))?
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?;
            match report {
                ResumeReport::Started { run_id } => Ok(json!({ "resumed": true, "runId": run_id })),
                ResumeReport::Skipped { reason, .. } => Err(reason),
            }
        }
        "get_trigger_status" => Ok(json!(state.triggers.status())),
        "list_runs" | "get_run" | "get_run_events" => {
            let Some(store) = crate::runstore::global() else {
                return Err("Run history is disabled (LOORS_RUN_STORE=off).".into());
            };
            let num =
                |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default);
            let cmd = cmd.to_string();
            let run_id = get_str(args, &["runId", "run_id"]);
            let status = get_str(args, &["status"]);
            let (limit, offset, after_seq) = (
                num("limit", 50) as usize,
                num("offset", 0) as usize,
                num("afterSeq", 0),
            );
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                match cmd.as_str() {
                    "list_runs" => Ok(json!(store.list_runs(
                        limit,
                        offset,
                        Some(status.as_str())
                    )?)),
                    "get_run" => Ok(json!(store.get_run(&run_id)?)),
                    _ => Ok(json!(store.run_events(&run_id, after_seq, limit.max(1))?)),
                }
            })
            .await
            .map_err(|e| format!("Run history query failed: {e}"))?
        }
        "start_webhook_trigger" => {
            let port_u64 = args.get("port").and_then(Value::as_u64).unwrap_or(14290);
            let port = u16::try_from(port_u64)
                .ok()
                .filter(|&p| p > 0)
                .ok_or("Invalid webhook port")?;
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let auth_token = get_opt_str(args, &["authToken", "auth_token"]);
            let url = state
                .triggers
                .start_webhook(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    port,
                    graph,
                    backend,
                    auth_token,
                )
                .await?;
            Ok(json!(url))
        }
        "stop_webhook_trigger" => {
            state.triggers.stop_webhook();
            Ok(json!(null))
        }
        "start_interval_trigger" => {
            let minutes = args.get("minutes").and_then(Value::as_u64).unwrap_or(30);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_interval(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    minutes,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_interval_trigger" => {
            state.triggers.stop_interval();
            Ok(json!(null))
        }
        "start_cron_trigger" => {
            let cron_expr = get_str(args, &["cronExpr", "cron_expr"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_cron(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    cron_expr,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

pub(in super::super) async fn rpc_group_6(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result: Result<Value, String> = match cmd {
        "stop_cron_trigger" => {
            state.triggers.stop_cron();
            Ok(json!(null))
        }
        "start_slack_trigger" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let status = state
                .triggers
                .start_slack(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    graph,
                    parse_backend(args),
                )
                .await?;
            Ok(json!(status))
        }
        "start_telegram_trigger" => {
            let bot_token = get_str(args, &["botToken", "bot_token"]);
            let allowed_chat_id = get_str(args, &["allowedChatId", "allowed_chat_id"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_telegram(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    bot_token,
                    allowed_chat_id,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_telegram_trigger" => {
            state.triggers.stop_telegram();
            Ok(json!(null))
        }
        "start_email_trigger" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let svc = state
                .triggers
                .start_email_from_graph(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(svc))
        }
        "stop_email_trigger" => {
            state.triggers.stop_email();
            Ok(json!(null))
        }
        "stop_trigger_service" => {
            let service_id = get_opt_str(args, &["serviceId", "service_id"]);
            match service_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => {
                    state.triggers.stop_service(id);
                }
                None => state.triggers.stop_all(),
            }
            Ok(json!(null))
        }
        "get_update_repo" => Ok(json!(updater::configured_update_repo().unwrap_or_default())),
        "set_update_repo" => {
            let repo = get_str(args, &["repo"]);
            Ok(json!(updater::save_update_repo(&repo)?))
        }
        "check_app_update" => {
            let repo = get_opt_str(args, &["repo"]);
            Ok(json!(updater::check_for_updates(repo).await?))
        }
        "pick_folder" | "pick_files" => {
            Err("Native OS file dialogs are only available in Desktop mode; enter the server path directly.".to_string())
        }
        "stage_uploaded_file" => {
            use base64::Engine as _;
            let name = get_str(args, &["name", "filename"]);
            let bytes = if let Some(raw_bytes) = args.get("bytes") {
                serde_json::from_value::<Vec<u8>>(raw_bytes.clone())
                    .map_err(|_| "Invalid byte array upload".to_string())?
            } else {
                let encoded = get_str(args, &["base64Data", "base64_data"]);
                if encoded.len() > 24 * 1024 * 1024 {
                    return Err("Upload exceeds size limit".into());
                }
                base64::engine::general_purpose::STANDARD
                    .decode(&encoded)
                    .map_err(|_| "Invalid base64 upload")?
            };
            let staged = tokio::task::spawn_blocking(move || {
                crate::stage_uploaded_file_blocking(name, bytes)
            })
            .await
            .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))??;
            Ok(json!(staged))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
