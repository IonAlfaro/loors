mod email_loops;
mod http;
mod payload;
mod slack;
mod telegram;
use self::email_loops::*;
pub use self::http::*;
use self::payload::*;
pub(crate) use self::slack::*;
use self::telegram::*;

pub mod cron;

mod config;
mod convenience;
mod service_start;
pub use self::config::*;

use crate::engine::executor::{expand_env_vars, validate_workflow_graph};
use crate::engine::types::{EngineEvent, RunOutcomeKind};
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify, Semaphore};

pub type TriggerEventSink = Arc<dyn Fn(String, EngineEvent) + Send + Sync>;

const MAX_WEBHOOK_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_SEEN_EMAIL_IDS: usize = 1000;
const SERVICE_QUEUE_CAPACITY: usize = 64;

const DESKTOP_WEBHOOK_ID: &str = "desktop-webhook";
const DESKTOP_INTERVAL_ID: &str = "desktop-interval";
const DESKTOP_CRON_ID: &str = "desktop-cron";
const DESKTOP_TELEGRAM_ID: &str = "desktop-telegram";
const DESKTOP_EMAIL_ID: &str = "desktop-email";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyPolicy {
    Skip,
    Queue,
    Parallel,
}

impl ConcurrencyPolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "skip" => Ok(Self::Skip),
            "queue" => Ok(Self::Queue),
            "parallel" => Ok(Self::Parallel),
            other => Err(format!(
                "Invalid concurrency policy '{other}' (expected skip, queue, or parallel)"
            )),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServiceOverrides {
    pub concurrency: Option<ConcurrencyPolicy>,
    pub max_concurrent: Option<usize>,
    pub run_immediately: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerServiceStatus {
    pub id: String,
    pub workflow_name: String,
    pub trigger_type: String,
    pub detail: String,
    pub concurrency: ConcurrencyPolicy,
    pub active_runs: usize,
    pub total_runs: u64,
    pub failed_runs: u64,
    pub last_triggered_at: Option<u64>,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TriggerStatus {
    pub webhook_running: bool,
    pub webhook_port: u16,
    pub interval_running: bool,
    pub interval_minutes: u64,
    pub telegram_running: bool,
    pub services: Vec<TriggerServiceStatus>,
}

#[derive(Debug, Clone)]
pub enum TriggerSpec {
    Webhook {
        host: String,
        port: u16,
        /// Bearer token; empty when the webhook is authorized by signature only.
        auth_token: String,
        /// Shared secret of an HMAC-SHA256 request signature (see `verify_signature`).
        signing_secret: Option<String>,
        /// How the sender signs its requests.
        signature_scheme: SignatureScheme,
    },
    Interval {
        minutes: u64,
        run_on_start: bool,
    },
    Cron {
        schedule: cron::CronSchedule,
        run_on_start: bool,
    },
    Telegram {
        bot_token: String,
        allowed_chat_ids: Vec<String>,
    },
    /// Slack through Socket Mode: the app connects out to Slack, so no public URL is needed.
    Slack {
        /// App-level token (`xapp-…`, scope `connections:write`).
        app_token: String,
        /// Bot token (`xoxb-…`) handed to the run's Slack notify nodes so they can answer.
        bot_token: Option<String>,
        allowed_channels: Vec<String>,
        allowed_users: Vec<String>,
    },
    EmailWebhook {
        host: String,
        port: u16,
        auth_token: String,
        allowed_senders: Vec<String>,
    },
    EmailPollApi {
        url: String,
        auth_token: Option<String>,
        poll_seconds: u64,
        allowed_senders: Vec<String>,
    },
    EmailImap {
        imap: crate::email::ImapConfig,
        mailbox: String,
        search_query: String,
        poll_seconds: u64,
        mark_seen: bool,
        allowed_senders: Vec<String>,
    },
}

impl TriggerSpec {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Webhook { .. } => "webhook",
            Self::Interval { .. } => "interval",
            Self::Cron { .. } => "cron",
            Self::Telegram { .. } => "telegram",
            Self::Slack { .. } => "slack",
            Self::EmailWebhook { .. } | Self::EmailPollApi { .. } | Self::EmailImap { .. } => {
                "email"
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Webhook { port: 0, .. } => {
                "POST /webhooks/<service id> (no own port)".to_string()
            }
            Self::Webhook { host, port, .. } => format!("http://{host}:{port}/trigger"),
            Self::Interval { minutes, .. } => format!("every {minutes}m"),
            Self::Cron { schedule, .. } => {
                format!("cron '{}' ({})", schedule.expr(), schedule.timezone_name())
            }
            Self::Telegram {
                allowed_chat_ids, ..
            } => format!("telegram ({} chat(s))", allowed_chat_ids.len()),
            Self::Slack {
                allowed_channels,
                allowed_users,
                ..
            } => format!(
                "slack socket mode ({} channel(s), {} user(s))",
                allowed_channels.len(),
                allowed_users.len()
            ),
            Self::EmailWebhook { host, port, .. } => {
                format!("email webhook http://{host}:{port}/email")
            }
            Self::EmailPollApi {
                url, poll_seconds, ..
            } => format!("email poll {url} (every {poll_seconds}s)"),
            Self::EmailImap {
                imap,
                mailbox,
                poll_seconds,
                ..
            } => format!(
                "email imap {}:{} ({mailbox}, every {poll_seconds}s)",
                imap.host, imap.port
            ),
        }
    }

    pub fn bind_endpoint(&self) -> Option<(String, u16)> {
        match self {
            Self::Webhook { host, port, .. } | Self::EmailWebhook { host, port, .. }
                if *port > 0 =>
            {
                Some((host.clone(), *port))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedTriggerConfig {
    pub spec: TriggerSpec,
    pub concurrency: ConcurrencyPolicy,
    pub max_concurrent: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TriggerCheckpoint {
    #[serde(default)]
    telegram_offset: i64,
    #[serde(default)]
    seen_email_ids: Vec<String>,
    #[serde(default)]
    last_fired_epoch: Option<u64>,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn safe_checkpoint_name(service_id: &str) -> String {
    let cleaned: String = service_id
        .chars()
        .take(80)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "service".to_string()
    } else {
        cleaned
    }
}

fn checkpoint_path(service_id: &str) -> PathBuf {
    crate::loors_data_dir()
        .join("trigger_state")
        .join(format!("{}.json", safe_checkpoint_name(service_id)))
}

fn load_checkpoint(service_id: &str) -> TriggerCheckpoint {
    let path = checkpoint_path(service_id);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<TriggerCheckpoint>(&raw).ok())
        .unwrap_or_default()
}

fn save_checkpoint(service_id: &str, cp: &TriggerCheckpoint) {
    use std::io::Write;
    let path = checkpoint_path(service_id);
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec_pretty(cp) else {
        return;
    };
    let Ok(mut tmp) = tempfile::NamedTempFile::new_in(dir) else {
        return;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    if tmp.write_all(&bytes).is_ok() && tmp.as_file().sync_all().is_ok() {
        let _ = tmp.persist(&path);
    }
}

fn validate_trigger_token(raw: &str, label: &str) -> Result<String, String> {
    let expanded = expand_env_vars(raw).trim().to_string();
    if expanded.len() >= 32 && expanded.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(expanded)
    } else {
        Err(format!(
            "{label} requires an authentication token of at least 32 printable ASCII characters (supports ${{ENV_VAR}})"
        ))
    }
}

fn validate_email_poll_url(raw: &str) -> Result<String, String> {
    let expanded = expand_env_vars(raw).trim().to_string();
    let url = reqwest::Url::parse(&expanded)
        .map_err(|_| "Email poll URL must be a valid HTTP(S) URL".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Email poll URL must use HTTP or HTTPS".into());
    }
    if url.scheme() == "http" {
        let loopback = url.host_str().is_some_and(|h| {
            h.eq_ignore_ascii_case("localhost")
                || h.trim_matches(|c| c == '[' || c == ']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !loopback {
            return Err(
                "Remote email poll URLs must use HTTPS; plain HTTP is allowed only on loopback"
                    .into(),
            );
        }
    }
    Ok(expanded)
}

fn cfg_str(cfg: &HashMap<String, Value>, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = cfg.get(*k).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
    }
    String::new()
}

fn cfg_u64(cfg: &HashMap<String, Value>, keys: &[&str], default: u64) -> u64 {
    for k in keys {
        if let Some(v) = cfg.get(*k) {
            if let Some(n) = v.as_u64() {
                return n;
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.trim().parse::<u64>() {
                    return n;
                }
            }
        }
    }
    default
}

fn cfg_bool(cfg: &HashMap<String, Value>, keys: &[&str], default: bool) -> bool {
    for k in keys {
        if let Some(v) = cfg.get(*k).and_then(Value::as_bool) {
            return v;
        }
    }
    default
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    expand_env_vars(raw)
        .split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Attempts per event before it goes to the dead-letter queue: the trigger node's `maxAttempts`,
/// else `LOORS_TRIGGER_MAX_ATTEMPTS`, else 1 (a failed run is never repeated unless asked).
fn trigger_max_attempts(graph: &WorkflowGraph) -> u32 {
    let from_node = graph
        .nodes
        .iter()
        .find(|node| node.data.kind == "trigger")
        .map(|node| cfg_u64(&node.data.config, &["maxAttempts"], 0))
        .filter(|n| *n > 0);
    let from_env = std::env::var("LOORS_TRIGGER_MAX_ATTEMPTS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());
    from_node.or(from_env).unwrap_or(1).clamp(1, 10) as u32
}

fn trigger_concurrency(
    graph: &WorkflowGraph,
    default_concurrency: ConcurrencyPolicy,
) -> Result<(ConcurrencyPolicy, usize), String> {
    let Some(node) = graph.nodes.iter().find(|node| node.data.kind == "trigger") else {
        return Ok((default_concurrency, 1));
    };
    let cfg = &node.data.config;
    let raw_policy = cfg_str(cfg, &["concurrencyPolicy"]);
    let concurrency = if raw_policy.is_empty() {
        default_concurrency
    } else {
        ConcurrencyPolicy::parse(&raw_policy)?
    };
    let max_concurrent = cfg_u64(cfg, &["maxConcurrent"], 2).clamp(1, 32) as usize;
    Ok((concurrency, max_concurrent))
}

type QueuedWorkflow = (WorkflowGraph, Option<String>);

struct ServiceRuntime {
    id: String,
    workflow_name: String,
    trigger_type: String,
    detail: String,
    concurrency: ConcurrencyPolicy,
    webhook_port: Option<u16>,
    interval_minutes: Option<u64>,
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    active_runs: Arc<AtomicUsize>,
    total_runs: Arc<AtomicU64>,
    failed_runs: Arc<AtomicU64>,
    last_triggered_at: Arc<Mutex<Option<u64>>>,
    run_seq: Arc<AtomicU64>,
    queue_tx: Mutex<Option<mpsc::Sender<QueuedWorkflow>>>,
    /// How many times a failed run is tried before its event goes to the dead-letter queue.
    max_attempts: u32,
    parallel_sem: Option<Arc<Semaphore>>,
    /// HTTP entry point of webhook-style services (also reachable as `/webhooks/<id>` on `serve`).
    endpoint: Mutex<Option<Endpoint>>,
}

impl ServiceRuntime {
    fn set_endpoint(&self, endpoint: Endpoint) {
        if let Ok(mut slot) = self.endpoint.lock() {
            *slot = Some(endpoint);
        }
    }

    fn snapshot(&self) -> TriggerServiceStatus {
        TriggerServiceStatus {
            id: self.id.clone(),
            workflow_name: self.workflow_name.clone(),
            trigger_type: self.trigger_type.clone(),
            detail: self.detail.clone(),
            concurrency: self.concurrency,
            active_runs: self.active_runs.load(Ordering::SeqCst),
            total_runs: self.total_runs.load(Ordering::SeqCst),
            failed_runs: self.failed_runs.load(Ordering::SeqCst),
            last_triggered_at: self.last_triggered_at.lock().ok().and_then(|g| *g),
            running: !self.stop_flag.load(Ordering::SeqCst),
        }
    }

    fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.stop_notify.notify_waiters();
        if let Ok(mut tx) = self.queue_tx.lock() {
            tx.take();
        }
        // The endpoint holds this runtime; letting go of it breaks the cycle.
        if let Ok(mut endpoint) = self.endpoint.lock() {
            endpoint.take();
        }
    }
}

#[derive(Clone, Default)]
pub struct TriggerManager {
    services: Arc<Mutex<HashMap<String, Arc<ServiceRuntime>>>>,
}

enum DispatchResult {
    Started(String),
    Queued,
    Skipped,
    /// The idempotency key was already seen: nothing new was started (holds the stored event id).
    Duplicate(String),
}

fn spawn_async<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    // Tests give each case its own history; tasks spawned from a test must write to the same one.
    #[cfg(test)]
    let fut = {
        let store = crate::runstore::current_override();
        async move {
            match store {
                Some(store) => crate::runstore::with_store(store, fut).await,
                None => fut.await,
            }
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        #[cfg(feature = "desktop")]
        {
            tauri::async_runtime::spawn(fut);
        }
        #[cfg(not(feature = "desktop"))]
        {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(fut);
                }
            });
        }
    }
}

fn start_run_tracked(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    event_id: Option<&str>,
) -> Result<(String, tokio::sync::oneshot::Receiver<()>), String> {
    let seq = runtime.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let tab_id = format!("svc:{}:run:{seq}", runtime.id);
    runtime.active_runs.fetch_add(1, Ordering::SeqCst);
    runtime.total_runs.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut ts) = runtime.last_triggered_at.lock() {
        *ts = Some(now_epoch_secs());
    }

    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let done_tx_cell = Arc::new(Mutex::new(Some(done_tx)));
    let finished_once = Arc::new(AtomicBool::new(false));
    let active_ref = runtime.active_runs.clone();
    let failed_ref = runtime.failed_runs.clone();
    let emit_clone = emit.clone();
    let emit_tab = tab_id.clone();

    let res = engine.start_run_in_tab(Some(tab_id), graph, backend, None, move |ev| {
        if let EngineEvent::RunFinished { ref outcome, .. } = ev {
            if !finished_once.swap(true, Ordering::SeqCst) {
                active_ref.fetch_sub(1, Ordering::SeqCst);
                if matches!(outcome, RunOutcomeKind::Failed | RunOutcomeKind::Exhausted) {
                    failed_ref.fetch_add(1, Ordering::SeqCst);
                }
                if let Ok(mut guard) = done_tx_cell.lock() {
                    if let Some(tx) = guard.take() {
                        let _ = tx.send(());
                    }
                }
            }
        }
        emit_clone(emit_tab.clone(), ev);
    });

    match res {
        Ok(run_id) => {
            if let Some(id) = event_id {
                crate::runstore::trigger_started(id, &run_id);
            }
            Ok((run_id, done_rx))
        }
        Err(err) => {
            runtime.active_runs.fetch_sub(1, Ordering::SeqCst);
            runtime.failed_runs.fetch_add(1, Ordering::SeqCst);
            Err(err)
        }
    }
}

fn dispatch_service_event(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
) -> Result<DispatchResult, String> {
    dispatch_keyed(runtime, graph, backend, engine, emit, None)
}

/// Stores the event, then hands it to the engine according to the service's concurrency policy.
/// The stored copy is what makes the event survive a restart, a full queue or a failing run.
/// A second event with the same idempotency key is reported as a duplicate and not run again.
fn dispatch_keyed(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    idempotency_key: Option<&str>,
) -> Result<DispatchResult, String> {
    if runtime.stop_flag.load(Ordering::SeqCst) {
        return Err("Trigger service is stopping".into());
    }
    let stored = serde_json::to_string(&graph).ok().and_then(|json| {
        crate::runstore::trigger_enqueue(
            &runtime.id,
            &runtime.trigger_type,
            idempotency_key,
            &json,
            runtime.max_attempts,
        )
    });
    let event_id = match stored {
        Some(Ok(event)) if event.duplicate => return Ok(DispatchResult::Duplicate(event.id)),
        Some(Ok(event)) => Some(event.id),
        Some(Err(err)) => {
            eprintln!(
                "[trigger:{}] event not stored, running it without a durable copy: {err}",
                runtime.id
            );
            None
        }
        None => None,
    };
    match dispatch_event(runtime, graph, backend, engine, emit, event_id.as_deref()) {
        Ok(DispatchResult::Skipped) => {
            if let Some(id) = &event_id {
                crate::runstore::trigger_skipped(
                    id,
                    "The service was busy and its policy drops events while it runs.",
                );
            }
            Ok(DispatchResult::Skipped)
        }
        Ok(other) => Ok(other),
        // The event is safe in the queue: report it as accepted and let the dispatcher retry.
        Err(err) => match event_id {
            Some(id) => {
                crate::runstore::trigger_requeue(&id, 5_000, &err);
                Ok(DispatchResult::Queued)
            }
            None => Err(err),
        },
    }
}

/// Dispatches the events that are waiting in the store for this service: retries of failed runs
/// and events left over from a previous process.
async fn run_event_dispatcher(
    runtime: Arc<ServiceRuntime>,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
        if runtime.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let due =
            crate::runstore::with_current(|store| store.claim_due_trigger_events(&runtime.id, 8))
                .and_then(Result::ok)
                .unwrap_or_default();
        for event in due {
            let graph: WorkflowGraph = match serde_json::from_str(&event.graph_json) {
                Ok(graph) => graph,
                Err(err) => {
                    crate::runstore::with_current(|store| {
                        store.trigger_event_dead(
                            &event.id,
                            &format!("The stored event cannot be read: {err}"),
                        )
                    });
                    continue;
                }
            };
            match dispatch_event(
                &runtime,
                graph,
                backend.clone(),
                &engine,
                &emit,
                Some(&event.id),
            ) {
                Ok(DispatchResult::Skipped) => {
                    crate::runstore::trigger_requeue(&event.id, 2_000, "The service is busy.")
                }
                Ok(_) => {}
                Err(err) => crate::runstore::trigger_requeue(&event.id, 5_000, &err),
            }
        }
    }
}

fn dispatch_event(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    event_id: Option<&str>,
) -> Result<DispatchResult, String> {
    if runtime.stop_flag.load(Ordering::SeqCst) {
        return Err("Trigger service is stopping".into());
    }
    match runtime.concurrency {
        ConcurrencyPolicy::Skip => {
            if runtime.active_runs.load(Ordering::SeqCst) > 0 {
                return Ok(DispatchResult::Skipped);
            }
            let (run_id, _done_rx) =
                start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
            Ok(DispatchResult::Started(run_id))
        }
        ConcurrencyPolicy::Queue => {
            let tx = runtime
                .queue_tx
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .ok_or_else(|| "Service queue closed".to_string())?;
            tx.try_send((graph, event_id.map(str::to_string)))
                .map_err(|_| "Service queue full (64 pending runs)".to_string())?;
            Ok(DispatchResult::Queued)
        }
        ConcurrencyPolicy::Parallel => {
            let Some(sem) = runtime.parallel_sem.clone() else {
                let (run_id, _done_rx) =
                    start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
                return Ok(DispatchResult::Started(run_id));
            };
            let Ok(permit) = sem.try_acquire_owned() else {
                return Ok(DispatchResult::Skipped);
            };
            let (run_id, done_rx) =
                start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
            spawn_async(async move {
                let _permit = permit;
                let _ = done_rx.await;
            });
            Ok(DispatchResult::Started(run_id))
        }
    }
}

impl TriggerManager {
    pub fn status(&self) -> TriggerStatus {
        let mut services = Vec::new();
        let mut webhook_running = false;
        let mut webhook_port = 14290u16;
        let mut interval_running = false;
        let mut interval_minutes = 30u64;
        let mut telegram_running = false;

        if let Ok(guard) = self.services.lock() {
            for svc in guard.values() {
                let snap = svc.snapshot();
                if snap.running {
                    match svc.trigger_type.as_str() {
                        "webhook" => {
                            webhook_running = true;
                            if let Some(p) = svc.webhook_port {
                                webhook_port = p;
                            }
                        }
                        "interval" => {
                            interval_running = true;
                            if let Some(m) = svc.interval_minutes {
                                interval_minutes = m;
                            }
                        }
                        "telegram" => {
                            telegram_running = true;
                        }
                        _ => {}
                    }
                }
                services.push(snap);
            }
        }
        services.sort_by(|a, b| a.id.cmp(&b.id));

        TriggerStatus {
            webhook_running,
            webhook_port,
            interval_running,
            interval_minutes,
            telegram_running,
            services,
        }
    }

    pub fn active_run_count(&self) -> usize {
        self.services
            .lock()
            .map(|g| {
                g.values()
                    .map(|s| s.active_runs.load(Ordering::SeqCst))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Hands an HTTP request to a webhook-style service (`POST /webhooks/<id>` on `serve`).
    /// `None` when no running service has an HTTP endpoint under that id.
    pub async fn handle_http(
        &self,
        service_id: &str,
        req: &crate::gateway::ParsedRequest,
    ) -> Option<crate::gateway::Reply> {
        let endpoint = {
            let guard = self.services.lock().ok()?;
            let runtime = guard.get(service_id)?;
            let slot = runtime.endpoint.lock().ok()?;
            slot.clone()?
        };
        // Both services accept their classic path; the router always uses the first.
        let path = if self.trigger_type_of(service_id).as_deref() == Some("email_webhook") {
            "/email"
        } else {
            "/trigger"
        };
        let (status, body) = endpoint(TriggerHttpRequest::from_parsed(req, path)).await;
        Some(crate::gateway::Reply::json(status, &body))
    }

    fn trigger_type_of(&self, service_id: &str) -> Option<String> {
        self.services
            .lock()
            .ok()?
            .get(service_id)
            .map(|s| s.trigger_type.clone())
    }

    pub fn stop_service(&self, service_id: &str) -> bool {
        if let Ok(mut guard) = self.services.lock() {
            if let Some(svc) = guard.remove(service_id) {
                svc.stop();
                return true;
            }
        }
        false
    }

    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.services.lock() {
            for (_, svc) in guard.drain() {
                svc.stop();
            }
        }
    }

    pub async fn wait_for_active_runs(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        while self.active_run_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    pub fn stop_webhook(&self) {
        self.stop_service(DESKTOP_WEBHOOK_ID);
    }

    pub fn stop_interval(&self) {
        self.stop_service(DESKTOP_INTERVAL_ID);
    }

    pub fn stop_cron(&self) {
        self.stop_service(DESKTOP_CRON_ID);
    }

    pub fn stop_telegram(&self) {
        self.stop_service(DESKTOP_TELEGRAM_ID);
    }

    pub fn stop_email(&self) {
        self.stop_service(DESKTOP_EMAIL_ID);
    }
}

#[cfg(test)]
mod tests;
