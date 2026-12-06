use super::*;

pub(super) fn get_str(args: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            return s.to_string();
        }
    }
    String::new()
}

pub(super) fn get_opt_str(args: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            return Some(s.to_string());
        }
    }
    None
}

pub(super) fn parse_backend(args: &Value) -> RuntimeBackendKind {
    args.get("backend")
        .and_then(|v| serde_json::from_value::<RuntimeBackendKind>(v.clone()).ok())
        .unwrap_or(RuntimeBackendKind::Auto)
}

// Network RPC policy is independent of the local desktop dispatcher.
// Default remains full for compatibility; operators can restrict the exposed surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcAccess {
    ReadOnly,
    /// Read-only plus the ability to list and resolve pending Human Gates.
    Approver,
    /// Approver plus launching the workflows published for operators.
    Operator,
    Execute,
    Full,
}

impl RpcAccess {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read_only" | "read-only" => Ok(Self::ReadOnly),
            "approver" => Ok(Self::Approver),
            "operator" => Ok(Self::Operator),
            "execute" => Ok(Self::Execute),
            "full" | "admin" => Ok(Self::Full),
            other => Err(format!(
                "Invalid RPC access role '{other}' (expected readonly, approver, operator, execute, or full)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Approver => "approver",
            Self::Operator => "operator",
            Self::Execute => "execute",
            Self::Full => "full",
        }
    }

    pub(super) fn rank(self) -> u8 {
        match self {
            Self::ReadOnly => 0,
            Self::Approver => 1,
            Self::Operator => 2,
            Self::Execute => 3,
            Self::Full => 4,
        }
    }

    pub fn cap(self, ceiling: Self) -> Self {
        if self.rank() <= ceiling.rank() {
            self
        } else {
            ceiling
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("LOORS_HEADLESS_RPC_ACCESS") {
            Ok(v) => match v.as_str() {
                "readonly" => Ok(Self::ReadOnly),
                "approver" => Ok(Self::Approver),
                "operator" => Ok(Self::Operator),
                "execute" => Ok(Self::Execute),
                "full" => Ok(Self::Full),
                _ => Err("Invalid LOORS_HEADLESS_RPC_ACCESS (readonly, approver, operator, execute, full)".into()),
            },
            Err(std::env::VarError::NotPresent) => Ok(Self::Full),
            Err(_) => Err("Invalid RPC access configuration".into()),
        }
    }

    pub fn allows(self, cmd: &str) -> bool {
        if self == Self::Full {
            return true;
        }
        if matches!(
            cmd,
            "ping_engine"
                | "get_app_version"
                | "detect_hardware"
                | "get_runtime_status"
                | "scan_local_models"
                | "get_engine_busy_state"
                | "list_saved_workflows"
                | "list_agent_sessions"
                | "get_trigger_status"
                | "get_update_repo"
                | "list_custom_nodes"
                | "get_shell_isolation"
                | "whoami"
        ) {
            return true;
        }
        // Approvers (and anything above them) may review and decide pending Human Gates,
        // and read the run history (it holds node outputs, so read-only metrics tokens cannot).
        if self.rank() >= Self::Approver.rank()
            && matches!(
                cmd,
                "list_pending_gates"
                    | "resolve_human_gate"
                    | "list_runs"
                    | "get_run"
                    | "get_run_events"
                    | "list_trigger_events"
                    | "get_run_usage"
                    | "get_usage_summary"
                    | "list_budgets"
                    | "list_connections"
                    | "list_run_artifacts"
            )
        {
            return true;
        }
        // Operators launch what a builder published, never a graph of their own.
        if self.rank() >= Self::Operator.rank()
            && matches!(
                cmd,
                "list_published_workflows" | "launch_published_workflow"
            )
        {
            return true;
        }
        // Until execution is sandboxed, arbitrary graphs and agent turns are
        // equivalent to full access. Restricted clients may only stop work.
        self.rank() >= Self::Execute.rank()
            && matches!(
                cmd,
                "stop_workflow"
                    | "stop_agent_turn"
                    | "stop_trigger_service"
                    | "stop_webhook_trigger"
                    | "stop_interval_trigger"
                    | "stop_cron_trigger"
                    | "stop_telegram_trigger"
                    | "stop_email_trigger"
            )
    }
}

/// Continue the runs a previous process left unfinished (see `LOORS_RESUME_RUNS`).
pub(super) fn resume_interrupted_runs(
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    sink: crate::engine::resume::ResumeSink,
) {
    use crate::engine::resume::{resume_interrupted, ResumePolicy, ResumeReport};
    let policy = ResumePolicy::from_env();
    for report in resume_interrupted(engine, backend, policy, &sink) {
        match report {
            ResumeReport::Started { run_id } => {
                eprintln!("[resume] Run {run_id} resumed from its checkpoint")
            }
            ResumeReport::Skipped { run_id, reason } => {
                eprintln!("[resume] Run {run_id} not resumed: {reason}")
            }
        }
    }
    // Now that every run that could continue has, settle the trigger events left behind.
    if let Some(Ok((requeued, dead))) =
        crate::runstore::with_current(|store| store.recover_trigger_events())
    {
        if requeued + dead > 0 {
            eprintln!("[resume] Trigger events: {requeued} put back in the queue, {dead} sent to the dead-letter queue");
        }
    }
}

pub(super) fn make_headless_trigger_sink(state: Arc<HeadlessState>) -> TriggerEventSink {
    Arc::new(move |tab_id, ev| {
        let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
        if let Some(obj) = val.as_object_mut() {
            obj.insert("tabId".to_string(), json!(tab_id));
        }
        state.emit_event("loors://engine-event", val);
    })
}

pub async fn dispatch_rpc(
    state: Arc<HeadlessState>,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    let access = state.rpc_access;
    dispatch_rpc_as(state, access, cmd, args).await
}

pub(super) fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .ok()
        .filter(|t| !t.chars().any(char::is_control))
}

/// `/api/runs/<run id>/artifacts/<file>` split into its run id and (decoded) file name.
pub(super) fn artifact_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("/api/runs/")?;
    let (run_id, file) = rest.split_once("/artifacts/")?;
    Some((run_id.to_string(), percent_decode(file)?))
}

pub(super) async fn artifact_download_reply(run_id: &str, name: &str) -> Reply {
    let missing = || Reply::json(404, &json!({"ok": false, "error": "No such file"}));
    let Some(path) =
        crate::engine::artifacts::open(&crate::engine::artifacts::base(), run_id, name)
    else {
        return missing();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return missing();
    };
    // The name is the only thing taken from the user: keep it to safe characters in the header.
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Reply {
        status: 200,
        headers: vec![
            ("content-type".into(), "application/octet-stream".into()),
            (
                "content-disposition".into(),
                format!("attachment; filename=\"{safe}\""),
            ),
            ("cache-control".into(), "no-store".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            ("referrer-policy".into(), "no-referrer".into()),
            (
                "content-security-policy".into(),
                "default-src 'none'; sandbox".into(),
            ),
        ],
        body: crate::gateway::ReplyBody::Full(bytes),
        close: false,
    }
}

pub(super) fn html_reply(status: u16, html: String) -> Reply {
    Reply {
        status,
        headers: vec![
            ("content-type".into(), "text/html; charset=utf-8".into()),
            ("cache-control".into(), "no-store".into()),
            ("referrer-policy".into(), "no-referrer".into()),
            ("x-frame-options".into(), "DENY".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            (
                "content-security-policy".into(),
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'".into(),
            ),
        ],
        body: crate::gateway::ReplyBody::Full(html.into_bytes()),
        close: true,
    }
}

/// `GET /approve/<token>` shows what is being decided; `POST` records the decision. Returns the
/// reply and the identity to audit. A link that is unknown, forged, expired or off is a plain 404.
pub(super) async fn approval_link_reply(
    state: &Arc<HeadlessState>,
    req: &ParsedRequest,
    token: &str,
) -> (Reply, String) {
    use crate::engine::approval_links as links;
    let invalid = || {
        html_reply(
            404,
            links::notice_page("Link not valid", "This link is not valid or has expired."),
        )
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let Some(secret) = links::secret() else {
        return (invalid(), "link:unknown".into());
    };
    let Ok(claims) = links::verify(&secret, token, now_ms) else {
        return (invalid(), "link:unknown".into());
    };
    let principal = format!("link:{}", claims.u);
    let gate = crate::runstore::with_current(|store| store.get_gate(&claims.r))
        .and_then(Result::ok)
        .flatten();
    let Some(gate) = gate else {
        return (invalid(), principal);
    };
    if gate.status != "pending" {
        return (
            html_reply(
                200,
                links::notice_page("Already decided", "This request has already been decided."),
            ),
            principal,
        );
    }
    if claims.approves() && gate.form_schema.is_some() {
        return (html_reply(200, links::notice_page("Open the panel", "This request needs a form to be filled in, so it can only be approved in the panel.")), principal);
    }
    match req.method.as_str() {
        "GET" => (
            html_reply(
                200,
                links::confirm_page(
                    &gate.node_title,
                    &gate.message,
                    gate.iteration,
                    claims.approves(),
                ),
            ),
            principal,
        ),
        "POST" => {
            let decision = crate::engine::HumanDecision {
                request_id: claims.r.clone(),
                approved: claims.approves(),
                feedback: if claims.approves() {
                    None
                } else {
                    links::form_feedback(&req.body)
                },
                channel: Some("link".to_string()),
                decided_by: Some(principal.clone()),
                data: None,
            };
            // Refuse before spending the link (four eyes, form), then let it through once.
            if let Err(error) = crate::engine::gate_form::authorize_decision(&decision) {
                return (
                    html_reply(403, links::notice_page("Not allowed", &error)),
                    principal,
                );
            }
            let first_use = crate::runstore::with_current(|store| {
                store.consume_gate_link(&claims.n, &claims.r)
            })
            .and_then(Result::ok)
            .unwrap_or(false);
            if !first_use {
                return (
                    html_reply(
                        410,
                        links::notice_page("Link already used", "This link has already been used."),
                    ),
                    principal,
                );
            }
            let args = json!({
                "decision": {"request_id": decision.request_id, "approved": decision.approved, "feedback": decision.feedback},
                "__principal": principal,
                "__channel": "link",
            });
            match dispatch_rpc_as(
                state.clone(),
                RpcAccess::Approver,
                "resolve_human_gate",
                args,
            )
            .await
            {
                Ok(_) => (
                    html_reply(
                        200,
                        links::notice_page(
                            "Done",
                            if claims.approves() {
                                "Approved. Thank you."
                            } else {
                                "Rejected. Thank you."
                            },
                        ),
                    ),
                    principal,
                ),
                Err(error) => (
                    html_reply(
                        409,
                        links::notice_page("Could not record the decision", &error),
                    ),
                    principal,
                ),
            }
        }
        _ => (
            html_reply(
                405,
                links::notice_page("Method not allowed", "Use the button on the page."),
            ),
            principal,
        ),
    }
}

pub async fn dispatch_rpc_as(
    state: Arc<HeadlessState>,
    access: RpcAccess,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    if !access.cap(state.rpc_access).allows(cmd) {
        return Err("RPC method disabled by server policy".into());
    }
    match cmd {
        "ping_engine" => Ok(json!("loors-core ready (headless)")),
        "get_app_version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        // The role this token really has (after the server ceiling): the panel picks its layout from it.
        "whoami" => Ok(json!({"role": access.cap(state.rpc_access).as_str()})),
        "detect_hardware" => {
            let profile = tokio::task::spawn_blocking(detect_hardware_profile).await
                .map_err(|e| format!("Hardware probe failed: {e}"))?;
            Ok(json!(profile))
        },
        "get_runtime_status" => Ok(json!(get_runtime_status())),
        "check_runtime_updates" => Ok(json!(check_runtime_updates(get_str(&args, &["locale"]) == "es").await?)),
        "install_runtime" => {
            let backend = parse_backend(&args);
            let st = state.clone();
            let info = install_runtime(backend, get_str(&args, &["locale"]) == "es", move |p| {
                st.emit_event("loors://runtime-download", p);
            })
            .await?;
            Ok(json!(info))
        }
        "uninstall_runtime" => {
            let backend = parse_backend(&args);
            uninstall_runtime(backend, get_str(&args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "set_custom_runtime_binary" => {
            let path = get_str(&args, &["path"]);
            save_custom_runtime_path(&path, get_str(&args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "scan_local_models" => Ok(json!(crate::scan_local_models_sync())),
        "search_hf_models" => {
            let query = get_str(&args, &["query"]);
            let sort = get_opt_str(&args, &["sort"]);
            let repos = search_hf_models(&query, sort.as_deref()).await?;
            Ok(json!(repos))
        }
        "list_hf_gguf_files" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let files = list_hf_gguf_files(&repo_id).await?;
            Ok(json!(files))
        }
        "download_hf_model" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            let st = state.clone();
            let revision = match args.get("revision") {
                None | Some(Value::Null) => None,
                Some(Value::String(sha)) => Some(sha.as_str()),
                Some(_) => return Err("Invalid Hugging Face revision".into()),
            };
            let path = run_managed_download(&state.downloads, &repo_id, &filename, revision, move |p| {
                st.emit_event("loors://model-download", p);
            })
            .await?;
            Ok(json!(path))
        }
        "cancel_model_download" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            Ok(json!(state.downloads.cancel(&repo_id, &filename)))
        }
        "pause_model_download" | "resume_model_download" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            Ok(json!(state.downloads.set_paused(&repo_id, &filename, cmd == "pause_model_download")))
        }
        "list_active_model_downloads" => Ok(json!(state.downloads.list_active())),
        "model_partial_stats" => {
            let stats = tokio::task::spawn_blocking(|| crate::models::manage_model_partials(None))
                .await.map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "clear_model_partials" => {
            let expected: crate::models::PartialDownloadStats = serde_json::from_value(
                args.get("expected").cloned().unwrap_or(Value::Null)
            ).map_err(|e| e.to_string())?;
            let stats = tokio::task::spawn_blocking(move || crate::models::manage_model_partials(Some(expected)))
                .await.map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "delete_local_model" => {
            let model_path = get_str(&args, &["path", "modelPath", "model_path"]);
            // Shared: only clearing partial downloads is exclusive; this model's own use lock protects it.
            let _operation = crate::MODEL_FILE_OPERATIONS.try_read()
                .map_err(|_| "Cannot delete a model while partial downloads are being cleared".to_string())?;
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
                },
            );
            Ok(json!(null))
        }
        "runtime_memory_sample" => Ok(json!(state.engine.llama.runtime_memory_sample().await)),
        "estimate_model_memory" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let cache_k = get_str(&args, &["cacheTypeK", "cache_type_k"]);
            let cache_v = get_str(&args, &["cacheTypeV", "cache_type_v"]);
            let estimate = tokio::task::spawn_blocking(move || {
                inference::estimate_model_memory(&model_path, &cache_k, &cache_v)
            }).await.map_err(|e| e.to_string())?;
            Ok(json!(estimate))
        }
        "get_model_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let agent_mode = args.get("agentMode").or_else(|| args.get("agent_mode"))
                .and_then(Value::as_bool).unwrap_or(false);
            Ok(json!(inference::load_model_profile_for_ui(&model_path, agent_mode)))
        }
        "save_model_tuning_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let profile: inference::ModelTuningProfile = serde_json::from_value(
                args.get("profile").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid profile: {e}"))?;
            inference::save_model_profile(&model_path, &profile)?;
            Ok(json!(null))
        }
        "reload_model_with_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let backend = parse_backend(&args);
            let profile: inference::ModelTuningProfile = serde_json::from_value(
                args.get("profile").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid profile: {e}"))?;
            let rt = crate::runtime::find_installed_binary(backend)
                .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
            inference::llama_cpp::validate_model_files(&model_path,
                Some(profile.mmproj_path.as_str()).filter(|p| !p.trim().is_empty()))?;
            let (cfg, normalized) = inference::resolve_load_config_from_profile(
                rt.binary_path, &model_path, profile, None, None,
            );
            let result = state.engine.llama.reload(cfg).await;
            let active = state.engine.llama.active_model().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: active.is_some(),
                    model_name: active.as_ref().map(|(name, _)| name.clone()),
                    context_size: active.as_ref().map(|(_, ctx)| *ctx),
                },
            );
            result?;
            inference::save_model_profile(&model_path, &normalized)
                .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))?;
            Ok(json!(null))
        }
        "get_cloud_providers" => Ok(json!(public_cloud_providers())),
        "save_cloud_providers" => {
            let providers: Vec<inference::cloud::CloudProviderConfig> = serde_json::from_value(
                args.get("providers").cloned().unwrap_or(json!([])),
            )
            .map_err(|e| format!("Invalid providers: {e}"))?;
            inference::cloud::save_public_cloud_providers(&providers)?;
            Ok(json!(null))
        }
        "fetch_cloud_provider_models" => {
            let provider: inference::cloud::CloudProviderConfig = serde_json::from_value(
                args.get("provider").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid provider: {e}"))?;
            let models = inference::cloud::fetch_public_provider_models(provider).await?;
            Ok(json!(models))
        }
        "get_mcp_servers" => Ok(json!(public_mcp_servers())),
        "save_mcp_servers" => {
            let servers: Vec<SavedMcpServer> = serde_json::from_value(
                args.get("servers").cloned().unwrap_or(json!([])),
            ).map_err(|_| "Invalid MCP servers configuration")?;
            crate::mcp::save_public_mcp_servers(&servers)?;
            Ok(json!(null))
        }
        "test_mcp_server" => {
            let config: McpServerConfig = serde_json::from_value(
                args.get("config").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid MCP config: {e}"))?;
            let workspace = get_str(&args, &["workspace"]);
            let tools = crate::mcp::probe_public_mcp_server(config, workspace).await?;
            Ok(json!(tools))
        }
        "list_saved_workflows" => Ok(json!(crate::list_saved_workflows_blocking())),
        "save_workflow_to_library" => {
            let name = get_str(&args, &["name"]);
            let content = get_str(&args, &["content"]);
            let create_only = args.get("createOnly").and_then(Value::as_bool);
            let path = crate::save_workflow_to_library_blocking(name, content, create_only)?;
            Ok(json!(path))
        }
        "load_workflow_from_library" => {
            let path = get_str(&args, &["path"]);
            let content = crate::load_workflow_from_library_blocking(path)?;
            Ok(json!(content))
        }
        "delete_workflow_from_library" => {
            let path = get_str(&args, &["path"]);
            crate::delete_workflow_from_library_blocking(path)?;
            Ok(json!(null))
        }
        "list_custom_nodes" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(list_custom_nodes(&workspace)))
        }
        "save_custom_node" => {
            let def: CustomNodeDef =
                serde_json::from_value(args.get("def").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid custom node: {e}"))?;
            Ok(json!(save_custom_node(def)?))
        }
        "delete_custom_node" => {
            let id = get_str(&args, &["id"]);
            delete_custom_node(&id)?;
            Ok(json!(null))
        }
        "list_skills" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(discover_skills(&workspace)))
        }
        "get_workspace_diff" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(capture_git_diff(&workspace).await))
        }
        "list_published_workflows" => Ok(json!(crate::operator::list_published())),
        "list_run_artifacts" => {
            let run_id = get_str(&args, &["runId", "run_id"]);
            Ok(json!(crate::engine::artifacts::list(&crate::engine::artifacts::base(), &run_id)))
        }
        "launch_published_workflow" => {
            let name = get_str(&args, &["name"]);
            let graph = crate::operator::launch_graph(&name, args.get("inputs").unwrap_or(&Value::Null))?;
            // Each launch has a tab of its own: starting a run cancels the previous one on the same tab.
            let tab = format!("operator-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
            let started = json!({
                "graph": graph,
                "tabId": tab,
                "backend": args.get("backend").cloned().unwrap_or(Value::Null),
                "__principal": args.get("__principal").cloned().unwrap_or(Value::Null),
            });
            // The graph comes from the server's library, so it may be started with the engine's own rights.
            let run_id = Box::pin(dispatch_rpc_as(state.clone(), RpcAccess::Full, "start_workflow", started)).await?;
            Ok(json!({ "runId": run_id, "workflow": name }))
        }
        "start_workflow" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            if graph_uses_local_model(&graph) && state.agent.is_running() {
                return Err("__GPU_BUSY_AGENT__".to_string());
            }
            let backend = parse_backend(&args);
            let start_node_id = get_opt_str(&args, &["startNodeId", "start_node_id"]);
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"])
                .unwrap_or_else(|| "default".to_string());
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
                args.get("__principal").and_then(Value::as_str).unwrap_or("local"),
            );
            Ok(json!(run_id))
        }
        "stop_workflow" => {
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"]);
            let _ = state.engine.stop_run_for(tab_id.as_deref());
            Ok(json!(null))
        }
        "send_agent_instruction" => {
            let text = get_str(&args, &["instruction", "text"]);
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
            decision.channel = Some(args.get("__channel").and_then(Value::as_str).unwrap_or("api").to_string());
            decision.decided_by = Some(
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_string(),
            );
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"]);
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
                Some(false) => return Err("This Human Gate was already decided or is closed.".into()),
                Some(true) => {
                    let _ = state.engine.resolve_human_gate_for(tab_id.as_deref(), decision);
                }
                None => state
                    .engine
                    .resolve_human_gate_for(tab_id.as_deref(), decision)?,
            }
            state.forget_pending_gate(&request_id);
            Ok(json!(null))
        }
        "list_pending_gates" => Ok(json!(state.list_pending_gates())),
        "get_engine_busy_state" => Ok(json!({
            "harnessRunning": state.engine.is_running(),
            "agentRunning": state.agent.is_running(),
        })),
        "list_agent_sessions" => {
            let sessions = tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
                .await.map_err(|_| "Session listing worker failed".to_string())??;
            Ok(json!(sessions))
        },
        "load_agent_session" => {
            let id = get_str(&args, &["id"]);
            Ok(json!(load_session_in(&sessions_dir(), &id)?))
        }
        "save_agent_session" => {
            let mut session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let id = session.id.clone();
            state.agent.with_idle_session(&id, || save_session_in(&sessions_dir(), &mut session))?;
            Ok(json!(session))
        }
        "delete_agent_session" => {
            let id = get_str(&args, &["id"]);
            state.agent.with_idle_session(&id, || delete_session_in(&sessions_dir(), &id))?;
            Ok(json!(null))
        }
        "recover_agent_session" => {
            let id = get_str(&args, &["id"]);
            let recovered = state
                .agent
                .with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))?;
            Ok(json!(recovered))
        }
        "run_agent_turn" => {
            let session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let user_prompt = get_str(&args, &["userPrompt", "user_prompt"]);
            let backend = parse_backend(&args);
            let override_ctx = args
                .get("overrideCtx")
                .or_else(|| args.get("override_ctx"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let attachments: Vec<String> = args
                .get("attachments")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let turn_id = get_opt_str(&args, &["turnId", "turn_id"]);
            let retry_message_id = get_opt_str(&args, &["retryMessageId", "retry_message_id"]);
            let locale_es = get_str(&args, &["locale"]) == "es";

            let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
            let override_ctx = match args.get("slotContext").and_then(Value::as_u64) {
                Some(tokens) if !is_cloud => {
                    let profile = inference::load_model_profile(&session.model_path);
                    Some(u32::try_from(tokens).ok()
                        .and_then(|tokens| tokens.checked_mul(profile.agent_parallelism.max(1)))
                        .ok_or("Requested context is too large for the shared agent runtime")?)
                }
                _ => override_ctx,
            };
            if !is_cloud && state.engine.is_running() {
                return Err("__GPU_BUSY_HARNESS__".to_string());
            }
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
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.stop_turn((!id.is_empty()).then_some(id.as_str()));
            Ok(json!(null))
        }
        "resolve_agent_permission" => {
            let decision: PermissionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid permission decision: {e}"))?;
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.resolve_permission((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "resolve_agent_question" => {
            let decision: QuestionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid question decision: {e}"))?;
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.resolve_question((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "undo_agent_tool_call" => {
            let session_id = get_str(&args, &["sessionId", "session_id"]);
            let message_id = get_str(&args, &["messageId", "message_id"]);
            let call_id = get_str(&args, &["callId", "call_id"]);
            let updated = state.agent.with_idle_session(&session_id, || {
                undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
            })?;
            Ok(json!(updated))
        }
        "read_workspace_memory_files" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(read_workspace_memory_files(&workspace)))
        }
        "clear_workspace_memory_file" => {
            let workspace = get_str(&args, &["workspace"]);
            let rel_path = get_str(&args, &["relPath", "rel_path"]);
            clear_workspace_memory_file(&workspace, &rel_path)?;
            Ok(json!(null))
        }
        "find_workspace_files" => {
            let workspace = get_str(&args, &["workspace"]);
            let query = get_str(&args, &["query"]);
            Ok(json!(crate::find_workspace_files(workspace, query).await?))
        }
        "read_workspace_file_preview" => {
            let workspace = get_str(&args, &["workspace"]);
            let rel_path = get_str(&args, &["relPath", "rel_path"]);
            Ok(json!(
                crate::read_workspace_file_preview(workspace, rel_path).await?
            ))
        }
        "read_generated_document" => {
            let session_id = get_str(&args, &["sessionId", "session_id"]);
            let message_id = get_str(&args, &["messageId", "message_id"]);
            let call_id = get_str(&args, &["callId", "call_id"]);
            Ok(json!(crate::read_generated_document(session_id, message_id, call_id).await?))
        }
        "read_screenshot_base64" => {
            let path = get_str(&args, &["path"]);
            Ok(json!(crate::read_screenshot_base64_blocking(path)?))
        }
        "browser_interact" => {
            let req: BrowserInteractRequest =
                serde_json::from_value(args.get("request").cloned().unwrap_or(args))
                    .map_err(|e| format!("Invalid browser request: {e}"))?;
            Ok(json!(browser_interact(req).await?))
        }
        "get_architect_skill_info" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(ensure_and_load_architect_skill(&workspace).1))
        }
        "stop_architect_chat" => {
            state.architect.stop_turn();
            Ok(json!(null))
        }
        "architect_chat" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let is_cloud = inference::cloud::is_cloud_model(&model_path);
            if !is_cloud && state.engine.is_running() {
                return Err("__GPU_BUSY_HARNESS__".to_string());
            }
            if !is_cloud && state.agent.is_running() {
                return Err("__GPU_BUSY_AGENT__".to_string());
            }
            let backend = parse_backend(&args);
            let context_size = args
                .get("contextSize")
                .or_else(|| args.get("context_size"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let reasoning_effort = get_opt_str(&args, &["reasoningEffort", "reasoning_effort"]);
            let messages: Vec<ArchitectMessageInput> = serde_json::from_value(
                args.get("messages").cloned().unwrap_or(json!([])),
            )
            .map_err(|e| format!("Invalid messages: {e}"))?;
            let current_graph_json = get_str(&args, &["currentGraphJson", "current_graph_json"]);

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
                let lease = state.engine.llama.lease_for_request(cfg, Some(cancel)).await?;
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
            let run_id = get_str(&args, &["runId", "run_id"]);
            crate::runstore::with_current(|store| store.run_usage(&run_id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
        }
        "get_usage_summary" => {
            let since = args.get("sinceMs").and_then(Value::as_u64).unwrap_or(0);
            let until = args.get("untilMs").and_then(Value::as_u64).unwrap_or(u64::MAX);
            let group = get_str(&args, &["groupBy", "group_by"]);
            crate::runstore::with_current(|store| store.usage_summary(since, until, &group))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "list_budgets" => crate::runstore::with_current(|store| store.list_budgets())
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows)),
        "set_budget" => {
            let scope = get_str(&args, &["scope"]);
            let period = get_str(&args, &["period"]);
            let limit_usd = args.get("limitUsd").and_then(Value::as_f64).unwrap_or(0.0);
            if !limit_usd.is_finite() || limit_usd <= 0.0 {
                return Err("limitUsd must be a number greater than 0".into());
            }
            let alert_pct = args.get("alertPct").and_then(Value::as_u64).unwrap_or(80).min(100) as u32;
            let limit_microusd = (limit_usd * 1_000_000.0).round() as u64;
            let id = crate::runstore::with_current(|store| store.set_budget(&scope, &period, limit_microusd, alert_pct))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            Ok(json!({ "id": id }))
        }
        "list_connections" => crate::connections::list_status().await.map(|rows| json!(rows)),
        "save_connection" => {
            let connection: crate::connections::Connection = serde_json::from_value(args.get("connection").cloned().ok_or("save_connection needs a connection")?)
                .map_err(|e| format!("Invalid connection: {e}"))?;
            crate::connections::save_connection(connection).map(|saved| json!(saved))
        }
        "delete_connection" => {
            let id = get_str(&args, &["id"]);
            if crate::connections::delete_connection(&id)? { Ok(json!({ "id": id })) } else { Err("No such connection.".into()) }
        }
        "authorize_connection_start" => crate::connections::authorize_start(&get_str(&args, &["id"])).await.map(|d| json!(d)),
        "authorize_connection_poll" => crate::connections::authorize_poll(&get_str(&args, &["id"])).await.map(|p| json!(p)),
        "delete_budget" => {
            let id = args.get("id").and_then(Value::as_i64).ok_or("delete_budget needs a numeric id")?;
            let removed = crate::runstore::with_current(|store| store.delete_budget(id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if removed { Ok(json!({ "id": id })) } else { Err("No such budget.".into()) }
        }
        "list_trigger_events" => {
            let num = |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default) as usize;
            let service = get_opt_str(&args, &["serviceId", "service_id"]);
            let status = get_opt_str(&args, &["status"]);
            let (limit, offset) = (num("limit", 50), num("offset", 0));
            crate::runstore::with_current(|store| store.list_trigger_events(service.as_deref(), status.as_deref(), limit, offset))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "retry_trigger_event" | "discard_trigger_event" => {
            let id = get_str(&args, &["eventId", "event_id"]);
            if id.is_empty() {
                return Err(format!("{cmd} needs an eventId"));
            }
            let changed = crate::runstore::with_current(|store| {
                if cmd == "retry_trigger_event" { store.retry_trigger_event(&id) } else { store.discard_trigger_event(&id) }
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
            let run_id = get_str(&args, &["runId", "run_id"]);
            if run_id.is_empty() {
                return Err("resume_run needs a runId".into());
            }
            let policy = if args.get("force").and_then(Value::as_bool).unwrap_or(false) {
                ResumePolicy::All
            } else {
                ResumePolicy::Safe
            };
            let backend = parse_backend(&args);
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
                crate::runstore::with_current(|store| resume_run(store, &st.engine, backend, &run_id, policy, &sink, true))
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
            let num = |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default);
            let cmd = cmd.to_string();
            let run_id = get_str(&args, &["runId", "run_id"]);
            let status = get_str(&args, &["status"]);
            let (limit, offset, after_seq) = (num("limit", 50) as usize, num("offset", 0) as usize, num("afterSeq", 0));
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                match cmd.as_str() {
                    "list_runs" => Ok(json!(store.list_runs(limit, offset, Some(status.as_str()))?)),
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
            let backend = parse_backend(&args);
            let auth_token = get_opt_str(&args, &["authToken", "auth_token"]);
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
            let backend = parse_backend(&args);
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
            let cron_expr = get_str(&args, &["cronExpr", "cron_expr"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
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
        "stop_cron_trigger" => {
            state.triggers.stop_cron();
            Ok(json!(null))
        }
        "start_telegram_trigger" => {
            let bot_token = get_str(&args, &["botToken", "bot_token"]);
            let allowed_chat_id = get_str(&args, &["allowedChatId", "allowed_chat_id"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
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
            let backend = parse_backend(&args);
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
            let service_id = get_opt_str(&args, &["serviceId", "service_id"]);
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
            let repo = get_str(&args, &["repo"]);
            Ok(json!(updater::save_update_repo(&repo)?))
        }
        "check_app_update" => {
            let repo = get_opt_str(&args, &["repo"]);
            Ok(json!(updater::check_for_updates(repo).await?))
        }
        "pick_folder" | "pick_files" => {
            Err("Native OS file dialogs are only available in Desktop mode; enter the server path directly.".to_string())
        }
        "stage_uploaded_file" => {
            use base64::Engine as _;
            let name = get_str(&args, &["name", "filename"]);
            let bytes = if let Some(raw_bytes) = args.get("bytes") {
                serde_json::from_value::<Vec<u8>>(raw_bytes.clone())
                    .map_err(|_| "Invalid byte array upload".to_string())?
            } else {
                let encoded = get_str(&args, &["base64Data", "base64_data"]);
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
        _ => Err(format!("Unknown RPC command: {cmd}")),
    }
}
