//! Commands from the network: what each role may call, and approval links.

use super::{rpc_commands, HeadlessState};
use crate::engine::EngineManager;
use crate::gateway::{ParsedRequest, Reply};
use crate::hardware::RuntimeBackendKind;
use crate::triggers::TriggerEventSink;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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
    /// Publishes, pauses and rolls back what the server runs on its own.
    Deploy,
    Full,
}

impl RpcAccess {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read_only" | "read-only" => Ok(Self::ReadOnly),
            "approver" => Ok(Self::Approver),
            "operator" => Ok(Self::Operator),
            "execute" => Ok(Self::Execute),
            "deploy" => Ok(Self::Deploy),
            "full" | "admin" => Ok(Self::Full),
            other => Err(format!(
                "Invalid RPC access role '{other}' (expected readonly, approver, operator, execute, deploy, or full)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Approver => "approver",
            Self::Operator => "operator",
            Self::Execute => "execute",
            Self::Deploy => "deploy",
            Self::Full => "full",
        }
    }

    pub(super) fn rank(self) -> u8 {
        match self {
            Self::ReadOnly => 0,
            Self::Approver => 1,
            Self::Operator => 2,
            Self::Execute => 3,
            Self::Deploy => 4,
            Self::Full => 5,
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
                "deploy" => Ok(Self::Deploy),
                "full" => Ok(Self::Full),
                _ => Err("Invalid LOORS_HEADLESS_RPC_ACCESS (readonly, approver, operator, execute, deploy, full)".into()),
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
                | "get_model_directory"
                | "get_engine_busy_state"
                | "list_saved_workflows"
                | "list_agent_sessions"
                | "get_trigger_status"
                | "get_update_repo"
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
                    | "list_deployments"
            )
        {
            return true;
        }
        // Publishing decides what the server runs on its own, shell steps included, but it
        // does not let the client run a graph or an agent turn of its own.
        if self.rank() >= Self::Deploy.rank()
            && matches!(
                cmd,
                "publish_deployment"
                    | "activate_deployment"
                    | "pause_deployment"
                    | "delete_deployment"
                    | "compare_deployment"
                    | "list_secrets"
                    | "set_secret"
                    | "delete_secret"
                    | "save_connection"
                    | "delete_connection"
                    | "authorize_connection_start"
                    | "authorize_connection_poll"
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
                    | "stop_bg_task"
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
                log::info!("Run {run_id} resumed from its checkpoint")
            }
            ResumeReport::Skipped { run_id, reason } => {
                log::warn!("Run {run_id} not resumed: {reason}")
            }
        }
    }
    // Now that every run that could continue has, settle the trigger events left behind.
    if let Some(Ok((requeued, dead))) =
        crate::runstore::with_current(|store| store.recover_trigger_events())
    {
        if requeued + dead > 0 {
            log::info!("Trigger events: {requeued} put back in the queue, {dead} sent to the dead-letter queue");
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
    // Ahead of the groups below, which save any account: that is for the full role.
    if cmd == "save_connection" && access.cap(state.rpc_access) != RpcAccess::Full {
        let connection: crate::connections::Connection =
            serde_json::from_value(args.get("connection").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("Invalid account: {e}"))?;
        return Ok(json!(
            crate::connections::create_public_connection(connection).await?
        ));
    }
    if let Some(value) = rpc_commands::dispatch(&state, cmd, &args).await? {
        return Ok(value);
    }
    match cmd {
        "list_deployments" => super::deployments::list().await,
        "compare_deployment" => super::deployments::compare(&args).await,
        // Names only, and write only: a value never leaves the server.
        "list_secrets" => Ok(json!(crate::secrets::list())),
        "set_secret" | "delete_secret" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
            let (name, value) = (text("name").to_string(), text("value").to_string());
            let delete = cmd == "delete_secret";
            let overwrite = args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            tokio::task::spawn_blocking(move || {
                if delete {
                    crate::secrets::delete(&name)
                } else if !overwrite {
                    crate::secrets::create(&name, &value)
                } else {
                    crate::secrets::set(&name, &value)
                }
            })
            .await
            .map_err(|_| "Secret worker failed".to_string())??;
            Ok(Value::Null)
        }
        "publish_deployment" => {
            let full = access.cap(state.rpc_access) == RpcAccess::Full;
            super::deployments::publish(&state, &args, full).await
        }
        "activate_deployment" => super::deployments::activate(&state, &args).await,
        "pause_deployment" => super::deployments::pause(&state, &args).await,
        "delete_deployment" => super::deployments::delete(&state, &args).await,
        "ping_engine" => Ok(json!("loors-core ready (headless)")),
        "get_app_version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        // The role this token really has (after the server ceiling): the panel picks its layout from it.
        "whoami" => Ok(json!({"role": access.cap(state.rpc_access).as_str()})),
        _ => Err(format!("Unknown RPC command: {cmd}")),
    }
}
