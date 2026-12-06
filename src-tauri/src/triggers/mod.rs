pub mod cron;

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

/// Parses and validates the embedded `trigger` node of a workflow graph.
pub fn parse_trigger_config(graph: &WorkflowGraph) -> Result<ParsedTriggerConfig, String> {
    let trig = graph
        .nodes
        .iter()
        .find(|n| n.data.kind == "trigger")
        .ok_or_else(|| {
            format!(
                "Workflow '{}' has no 'trigger' node; add a Trigger node (cron, interval, webhook, telegram, or email) to run it as a service.",
                graph.name
            )
        })?;
    let cfg = &trig.data.config;
    let trigger_type = cfg_str(cfg, &["triggerType"]).to_ascii_lowercase();
    let trigger_type = if trigger_type.is_empty() {
        "webhook".to_string()
    } else {
        trigger_type
    };

    let spec = match trigger_type.as_str() {
        "webhook" => {
            let host = {
                let h = expand_env_vars(&cfg_str(cfg, &["webhookHost"]));
                if h.trim().is_empty() {
                    "127.0.0.1".to_string()
                } else {
                    h.trim().to_string()
                }
            };
            let port_u64 = cfg_u64(cfg, &["webhookPort"], 14290);
            // 0 = no port of its own: the service is reached only at `/webhooks/<id>` on `serve`.
            let port =
                u16::try_from(port_u64).map_err(|_| "Invalid webhookPort (expected 0..=65535)")?;
            let signature_scheme = SignatureScheme::from_config(
                &cfg_str(cfg, &["webhookSignatureMode"]),
                &cfg_str(cfg, &["webhookSignatureHeader"]),
                &cfg_str(cfg, &["webhookSignaturePrefix"]),
            )?;
            let raw_token = cfg_str(cfg, &["webhookToken", "authToken"]);
            let raw_secret = expand_env_vars(&cfg_str(cfg, &["webhookSigningSecret"]));
            let signing_secret = match raw_secret.trim() {
                "" => None,
                secret if secret.len() >= 16 && secret.bytes().all(|b| b.is_ascii_graphic()) => Some(secret.to_string()),
                _ => return Err("Webhook trigger: webhookSigningSecret must be at least 16 printable ASCII characters".into()),
            };
            // A signing secret can stand in for the Bearer token (senders such as GitHub cannot send one).
            let auth_token = if signing_secret.is_some() && raw_token.trim().is_empty() {
                String::new()
            } else {
                validate_trigger_token(&raw_token, "Webhook trigger")?
            };
            TriggerSpec::Webhook {
                host,
                port,
                auth_token,
                signing_secret,
                signature_scheme,
            }
        }
        "interval" => {
            let minutes = cfg_u64(cfg, &["intervalMinutes"], 30).max(1);
            let run_on_start = cfg_bool(cfg, &["runOnStart"], false);
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            }
        }
        "cron" => {
            let raw_expr = cfg_str(cfg, &["cronExpr", "cronExpression"]);
            if raw_expr.is_empty() {
                return Err(
                    "Cron trigger requires a non-empty 'cronExpr' (e.g. '0 * * * *' or '@hourly')"
                        .into(),
                );
            }
            let schedule = cron::CronSchedule::parse(&raw_expr)?
                .with_timezone(&cfg_str(cfg, &["cronTimezone", "timezone"]))?;
            let run_on_start = cfg_bool(cfg, &["runOnStart"], false);
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            }
        }
        "telegram" => {
            let raw_token = cfg_str(cfg, &["botToken"]);
            let bot_token = expand_env_vars(&raw_token).trim().to_string();
            if bot_token.is_empty() {
                return Err(
                    "Telegram trigger requires 'botToken' (supports ${TELEGRAM_BOT_TOKEN})".into(),
                );
            }
            let allowed_chat_ids =
                parse_csv_list(&cfg_str(cfg, &["allowedChatId", "allowedChatIds"]));
            if allowed_chat_ids.is_empty() {
                return Err("Telegram trigger requires at least one 'allowedChatId' (fail-closed security policy)".into());
            }
            TriggerSpec::Telegram {
                bot_token,
                allowed_chat_ids,
            }
        }
        "slack" => {
            let app_token = expand_env_vars(&cfg_str(cfg, &["slackAppToken"]))
                .trim()
                .to_string();
            if !app_token.starts_with("xapp-") {
                return Err("Slack trigger requires 'slackAppToken' (an app-level token starting with xapp-, supports ${SLACK_APP_TOKEN})".into());
            }
            let bot_token = Some(
                expand_env_vars(&cfg_str(cfg, &["slackBotToken"]))
                    .trim()
                    .to_string(),
            )
            .filter(|t| !t.is_empty());
            let allowed_channels = parse_csv_list(&cfg_str(cfg, &["slackAllowedChannels"]));
            let allowed_users = parse_csv_list(&cfg_str(cfg, &["slackAllowedUsers"]));
            if allowed_channels.is_empty() && allowed_users.is_empty() {
                return Err("Slack trigger requires 'slackAllowedChannels' or 'slackAllowedUsers' (fail-closed security policy)".into());
            }
            TriggerSpec::Slack {
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
            }
        }
        "email" => {
            let mode = cfg_str(cfg, &["emailMode"]).to_ascii_lowercase();
            let allowed_senders: Vec<String> =
                parse_csv_list(&cfg_str(cfg, &["emailAllowedSenders"]))
                    .into_iter()
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
            if mode == "imap" {
                let host = expand_env_vars(&cfg_str(cfg, &["imapHost"]))
                    .trim()
                    .to_string();
                if host.is_empty() {
                    return Err("IMAP email trigger requires 'imapHost'".into());
                }
                let port_u64 = cfg_u64(cfg, &["imapPort"], 993);
                let port = u16::try_from(port_u64)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or("Invalid imapPort (expected 1..=65535)")?;
                let tls = cfg_bool(cfg, &["imapTls"], true);
                if !tls && !crate::email::is_loopback_host(&host) {
                    return Err("Remote IMAP email trigger must use TLS".into());
                }
                let username = expand_env_vars(&cfg_str(cfg, &["imapUser"]))
                    .trim()
                    .to_string();
                let password = expand_env_vars(&cfg_str(cfg, &["imapPassword"]));
                if username.is_empty()
                    || (password.is_empty() && cfg_str(cfg, &["connection"]).is_empty())
                {
                    return Err("IMAP email trigger requires 'imapUser' and 'imapPassword' (or an OAuth 'connection')".into());
                }
                let mailbox = {
                    let m = cfg_str(cfg, &["imapMailbox"]);
                    if m.is_empty() {
                        "INBOX".to_string()
                    } else {
                        m
                    }
                };
                let search_query = {
                    let q = cfg_str(cfg, &["imapSearch"]);
                    if q.is_empty() {
                        "UNSEEN".to_string()
                    } else {
                        q
                    }
                };
                let poll_seconds = cfg_u64(cfg, &["emailPollSeconds"], 60).clamp(15, 86_400);
                let mark_seen = cfg_bool(cfg, &["imapMarkSeen"], false);
                TriggerSpec::EmailImap {
                    imap: crate::email::ImapConfig {
                        host,
                        port,
                        tls,
                        username,
                        password,
                        connection: cfg_str(cfg, &["connection"]),
                    },
                    mailbox,
                    search_query,
                    poll_seconds,
                    mark_seen,
                    allowed_senders,
                }
            } else if mode == "poll_api" || mode == "poll" {
                let url = validate_email_poll_url(&cfg_str(cfg, &["emailPollUrl"]))?;
                let raw_tok = cfg_str(cfg, &["emailPollToken", "emailAuthToken"]);
                let auth_token = if raw_tok.is_empty() {
                    None
                } else {
                    let expanded = expand_env_vars(&raw_tok).trim().to_string();
                    if expanded.is_empty() {
                        return Err(
                            "Email poll auth token env variable resolved to empty string".into(),
                        );
                    }
                    Some(expanded)
                };
                let poll_seconds = cfg_u64(cfg, &["emailPollSeconds"], 60).clamp(15, 86_400);
                TriggerSpec::EmailPollApi {
                    url,
                    auth_token,
                    poll_seconds,
                    allowed_senders,
                }
            } else {
                let host = {
                    let h = expand_env_vars(&cfg_str(cfg, &["emailWebhookHost", "webhookHost"]));
                    if h.trim().is_empty() {
                        "127.0.0.1".to_string()
                    } else {
                        h.trim().to_string()
                    }
                };
                let port_u64 = cfg_u64(cfg, &["emailWebhookPort", "webhookPort"], 14291);
                let port = u16::try_from(port_u64)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or("Invalid emailWebhookPort (expected 1..=65535)")?;
                let raw_tok = cfg_str(cfg, &["emailAuthToken", "webhookToken", "authToken"]);
                let auth_token = validate_trigger_token(&raw_tok, "Email webhook trigger")?;
                TriggerSpec::EmailWebhook {
                    host,
                    port,
                    auth_token,
                    allowed_senders,
                }
            }
        }
        other => {
            return Err(format!(
                "Unsupported triggerType '{other}' (expected webhook, interval, cron, telegram, email, or slack)"
            ));
        }
    };

    let default_concurrency = match &spec {
        TriggerSpec::Interval { .. } | TriggerSpec::Cron { .. } => ConcurrencyPolicy::Skip,
        _ => ConcurrencyPolicy::Queue,
    };
    let (concurrency, max_concurrent) = trigger_concurrency(graph, default_concurrency)?;
    Ok(ParsedTriggerConfig {
        spec,
        concurrency,
        max_concurrent,
    })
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

/// Largest clock difference accepted when a request carries a signed timestamp.
const SIGNATURE_MAX_SKEW_SECS: u64 = 300;

/// Checks an HMAC-SHA256 request signature, in the form most senders use (`sha256=<hex>` in
/// `X-Loors-Signature`, or `X-Hub-Signature-256` as GitHub sends it). The signature covers the
/// raw body. If the request also has an `X-Loors-Timestamp` (Unix seconds), the signature must
/// cover `<timestamp>.<body>` and the timestamp must be within 5 minutes of now, which stops a
/// captured request from being replayed later.
fn verify_signature(secret: &str, req: &TriggerHttpRequest) -> bool {
    use hmac::{Hmac, Mac};
    let Some(signature) = req.signature.as_deref() else {
        return false;
    };
    let Ok(expected) = hex::decode(
        signature
            .trim()
            .strip_prefix("sha256=")
            .unwrap_or(signature.trim()),
    ) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    if let Some(raw_timestamp) = req.timestamp.as_deref() {
        let Ok(timestamp) = raw_timestamp.trim().parse::<u64>() else {
            return false;
        };
        if now_epoch_secs().abs_diff(timestamp) > SIGNATURE_MAX_SKEW_SECS {
            return false;
        }
        mac.update(timestamp.to_string().as_bytes());
        mac.update(b".");
    }
    mac.update(&req.body);
    mac.verify_slice(&expected).is_ok()
}

/// How a webhook sender signs its requests. All schemes are HMAC-SHA256 over the raw body
/// (some with a timestamp), compared in constant time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureScheme {
    /// `X-Loors-Signature` / `X-Hub-Signature-256` with optional `X-Loors-Timestamp`.
    Loors,
    /// GitHub: `X-Hub-Signature-256: sha256=<hex>`.
    Github,
    /// Stripe: `Stripe-Signature: t=<unix>,v1=<hex>` over `<t>.<body>`, within 5 minutes.
    Stripe,
    /// Slack: `X-Slack-Signature: v0=<hex>` over `v0:<timestamp>:<body>`, within 5 minutes.
    Slack,
    /// Any other sender: the hex digest of the body in `header`, after an optional `prefix`.
    Generic { header: String, prefix: String },
}

impl SignatureScheme {
    fn from_config(mode: &str, header: &str, prefix: &str) -> Result<Self, String> {
        Ok(match mode.trim().to_ascii_lowercase().as_str() {
            "" | "loors" => Self::Loors,
            "github" => Self::Github,
            "stripe" => Self::Stripe,
            "slack" => Self::Slack,
            "generic" => {
                let header = header.trim().to_ascii_lowercase();
                if header.is_empty() || !header.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err("Webhook trigger: webhookSignatureHeader is required (and must be a header name) for the generic mode".into());
                }
                Self::Generic { header, prefix: prefix.trim().to_string() }
            }
            other => return Err(format!("Webhook trigger: unknown webhookSignatureMode '{other}' (loors, github, stripe, slack, generic)")),
        })
    }

    fn verify(&self, secret: &str, req: &TriggerHttpRequest) -> bool {
        use hmac::{Hmac, Mac};
        let header = |name: &str| req.headers.get(name).map(|v| v.trim().to_string());
        let fresh = |ts: &str| {
            ts.parse::<u64>()
                .is_ok_and(|t| now_epoch_secs().abs_diff(t) <= SIGNATURE_MAX_SKEW_SECS)
        };
        let check = |signed: Vec<u8>, candidates: Vec<String>| -> bool {
            let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
                return false;
            };
            mac.update(&signed);
            let expected = mac.finalize().into_bytes();
            // Every candidate is compared, so timing does not reveal which one was close.
            candidates.iter().fold(false, |ok, candidate| {
                let matches = hex::decode(candidate).is_ok_and(|bytes| {
                    let Ok(mut m) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
                        return false;
                    };
                    m.update(&signed);
                    m.verify_slice(&bytes).is_ok() && bytes.len() == expected.len()
                });
                ok | matches
            })
        };
        match self {
            Self::Loors => verify_signature(secret, req),
            Self::Github => header("x-hub-signature-256")
                .and_then(|v| v.strip_prefix("sha256=").map(str::to_string))
                .is_some_and(|sig| check(req.body.clone(), vec![sig])),
            Self::Stripe => {
                let Some(value) = header("stripe-signature") else {
                    return false;
                };
                let mut timestamp = None;
                let mut signatures = Vec::new();
                for part in value.split(',') {
                    match part.trim().split_once('=') {
                        Some(("t", t)) => timestamp = Some(t.to_string()),
                        Some(("v1", sig)) => signatures.push(sig.to_string()),
                        _ => {}
                    }
                }
                let Some(timestamp) = timestamp.filter(|t| fresh(t)) else {
                    return false;
                };
                let mut signed = format!("{timestamp}.").into_bytes();
                signed.extend_from_slice(&req.body);
                check(signed, signatures)
            }
            Self::Slack => {
                let (Some(sig), Some(timestamp)) = (
                    header("x-slack-signature"),
                    header("x-slack-request-timestamp"),
                ) else {
                    return false;
                };
                let Some(sig) = sig.strip_prefix("v0=") else {
                    return false;
                };
                if !fresh(&timestamp) {
                    return false;
                }
                let mut signed = format!("v0:{timestamp}:").into_bytes();
                signed.extend_from_slice(&req.body);
                check(signed, vec![sig.to_string()])
            }
            Self::Generic {
                header: name,
                prefix,
            } => header(name)
                .and_then(|v| v.strip_prefix(prefix.as_str()).map(str::to_string))
                .is_some_and(|sig| check(req.body.clone(), vec![sig])),
        }
    }
}

fn verify_bearer_hmac(expected_token: &str, authorization_header: Option<&str>) -> bool {
    use hmac::{Hmac, Mac};
    let Some(candidate) = authorization_header.and_then(|v| {
        v.strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
    }) else {
        return false;
    };
    let Ok(mut expected_mac) = Hmac::<sha2::Sha256>::new_from_slice(expected_token.as_bytes())
    else {
        return false;
    };
    expected_mac.update(b"loors-trigger-auth-v1");
    let Ok(mut candidate_mac) = Hmac::<sha2::Sha256>::new_from_slice(candidate.as_bytes()) else {
        return false;
    };
    candidate_mac.update(b"loors-trigger-auth-v1");
    expected_mac
        .verify_slice(&candidate_mac.finalize().into_bytes())
        .is_ok()
}

struct TriggerHttpRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    idempotency_key: Option<String>,
    signature: Option<String>,
    timestamp: Option<String>,
    /// Every request header, lower-cased (signature schemes read their own).
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl TriggerHttpRequest {
    fn from_parsed(req: &crate::gateway::ParsedRequest, path: &str) -> Self {
        let header = |name: &str| req.headers.get(name).cloned();
        Self {
            method: req.method.clone(),
            path: path.to_string(),
            authorization: header("authorization"),
            idempotency_key: header("idempotency-key"),
            signature: header("x-loors-signature").or_else(|| header("x-hub-signature-256")),
            timestamp: header("x-loors-timestamp"),
            headers: req.headers.clone(),
            body: req.body.clone(),
        }
    }
}

type EndpointFuture = std::pin::Pin<Box<dyn std::future::Future<Output = (u16, Value)> + Send>>;
/// What a webhook-style service does with an HTTP request: an HTTP status and a JSON answer.
type Endpoint = Arc<dyn Fn(TriggerHttpRequest) -> EndpointFuture + Send + Sync>;

/// Accepts connections for a service on its own port and serves them through the gateway.
async fn run_endpoint_listener(
    listener: TcpListener,
    runtime: Arc<ServiceRuntime>,
    endpoint: Endpoint,
) {
    let limit = Arc::new(Semaphore::new(32));
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let accepted = tokio::select! {
            res = listener.accept() => res,
            _ = runtime.stop_notify.notified() => break,
        };
        let Ok((socket, _)) = accepted else { continue };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let endpoint = endpoint.clone();
        spawn_async(async move {
            let _permit = permit;
            let _ = crate::gateway::serve_connection_limited(
                socket,
                MAX_WEBHOOK_BODY_BYTES,
                move |req, _| {
                    let endpoint = endpoint.clone();
                    async move {
                        let path = req.path.clone();
                        let (status, body) =
                            endpoint(TriggerHttpRequest::from_parsed(&req, &path)).await;
                        crate::gateway::Reply::json(status, &body)
                    }
                },
            )
            .await;
        });
    }
}

fn merge_trigger_template(existing: &str, header: &str, payload: &str) -> String {
    let trimmed = existing.trim();
    if trimmed.contains("{{payload}}") {
        return trimmed.replace("{{payload}}", payload);
    }
    if trimmed.is_empty() || trimmed == "Automatic run on event" {
        format!("[{header}]:\n{payload}")
    } else {
        format!("{trimmed}\n\n[{header}]:\n{payload}")
    }
}

fn inject_payload(graph: &mut WorkflowGraph, header: &str, payload: &str) {
    if payload.trim().is_empty() {
        return;
    }
    if let Some(trig) = graph.nodes.iter_mut().find(|n| n.data.kind == "trigger") {
        let existing = trig
            .data
            .config
            .get("payloadTemplate")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        trig.data.config.insert(
            "payloadTemplate".to_string(),
            Value::String(merge_trigger_template(&existing, header, payload)),
        );
    } else if let Some(inp) = graph.nodes.iter_mut().find(|n| n.data.kind == "task_input") {
        let base_prompt = inp
            .data
            .config
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let combined = if base_prompt.trim().is_empty() {
            format!("[{header}]:\n{payload}")
        } else {
            format!("{base_prompt}\n\n[{header}]:\n{payload}")
        };
        inp.data
            .config
            .insert("prompt".to_string(), Value::String(combined));
    }
}

#[derive(Debug, Clone)]
struct ParsedEmail {
    message_id: String,
    from: String,
    to: String,
    subject: String,
    body: String,
    attachments: Vec<String>,
}

fn extract_email_address(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.rfind('<') {
        if let Some(end) = trimmed[start + 1..].find('>') {
            return trimmed[start + 1..start + 1 + end]
                .trim()
                .to_ascii_lowercase();
        }
    }
    trimmed.to_ascii_lowercase()
}

pub(crate) fn sender_allowed(from: &str, allowed_senders: &[String]) -> bool {
    if allowed_senders.is_empty() {
        return true;
    }
    let addr = extract_email_address(from);
    allowed_senders.iter().any(|rule| {
        let r = rule.trim().to_ascii_lowercase();
        if r.starts_with('@') {
            addr.ends_with(&r)
        } else {
            addr == r
        }
    })
}

fn resolve_trigger_workspace(graph: &WorkflowGraph) -> PathBuf {
    let raw = graph
        .nodes
        .iter()
        .find(|n| n.data.kind == "trigger")
        .and_then(|n| n.data.config.get("workspace").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            graph
                .nodes
                .iter()
                .find(|n| n.data.kind == "task_input")
                .and_then(|n| n.data.config.get("workspace").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or(".");
    PathBuf::from(raw.trim())
}

fn save_json_email_attachments(val: &Value, message_id: &str, workspace: &Path) -> Vec<String> {
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    let Some(arr) = val.get("attachments").and_then(Value::as_array) else {
        return Vec::new();
    };
    let folder = crate::email::sanitize_attachment_filename(message_id);
    let attach_dir = workspace.join(".loors").join("inbox").join(folder);
    let mut saved = Vec::new();
    for item in arr.iter().take(20) {
        let Some(map) = item.as_object() else {
            continue;
        };
        let filename = map
            .get("filename")
            .or_else(|| map.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("attachment.bin");
        let b64 = map
            .get("content_base64")
            .or_else(|| map.get("contentBytes"))
            .or_else(|| map.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if b64.trim().is_empty() {
            continue;
        }
        let compact: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        if let Ok(bytes) = BASE64.decode(&compact) {
            if let Ok(rel) =
                crate::email::save_attachment_bytes(&attach_dir, workspace, filename, &bytes)
            {
                saved.push(rel);
            }
        }
    }
    saved
}

fn parse_email_json(val: &Value) -> Option<ParsedEmail> {
    let obj = val.as_object()?;
    let from = obj
        .get("from")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| {
                    v.pointer("/emailAddress/address")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .or_else(|| v.get("address").and_then(Value::as_str).map(str::to_string))
        })
        .or_else(|| {
            obj.get("sender")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let to = obj
        .get("to")
        .and_then(|v| {
            v.as_str().map(str::to_string).or_else(|| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str().or_else(|| {
                                x.pointer("/emailAddress/address").and_then(Value::as_str)
                            })
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
            })
        })
        .unwrap_or_default();
    let subject = obj
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("(no subject)")
        .trim()
        .to_string();
    let body = obj
        .get("text")
        .or_else(|| obj.get("plain"))
        .or_else(|| obj.get("textBody"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            obj.get("body").and_then(|b| {
                b.as_str()
                    .map(str::to_string)
                    .or_else(|| b.get("content").and_then(Value::as_str).map(str::to_string))
            })
        })
        .or_else(|| obj.get("html").and_then(Value::as_str).map(str::to_string))
        .or_else(|| {
            obj.get("bodyPreview")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            obj.get("snippet")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();

    if from.trim().is_empty() && subject == "(no subject)" && body.trim().is_empty() {
        return None;
    }

    let message_id = obj
        .get("message_id")
        .or_else(|| obj.get("messageId"))
        .or_else(|| obj.get("internetMessageId"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(from.as_bytes());
            hasher.update(b"\0");
            hasher.update(subject.as_bytes());
            hasher.update(b"\0");
            hasher.update(body.as_bytes());
            format!("sha256:{}", hex::encode(hasher.finalize()))
        });

    Some(ParsedEmail {
        message_id,
        from: from.trim().to_string(),
        to: to.trim().to_string(),
        subject,
        body: body.trim().to_string(),
        attachments: Vec::new(),
    })
}

fn inject_email(graph: &mut WorkflowGraph, email: &ParsedEmail) {
    let attach_json =
        serde_json::to_string(&email.attachments).unwrap_or_else(|_| "[]".to_string());
    let formatted = if email.attachments.is_empty() {
        format!(
            "From: {}\nTo: {}\nSubject: {}\nMessage-ID: {}\n\n{}",
            email.from, email.to, email.subject, email.message_id, email.body
        )
    } else {
        format!(
            "From: {}\nTo: {}\nSubject: {}\nMessage-ID: {}\nAttachments: {}\n\n{}",
            email.from,
            email.to,
            email.subject,
            email.message_id,
            email.attachments.join(", "),
            email.body
        )
    };
    inject_payload(graph, "Email", &formatted);
    if let Some(trig) = graph.nodes.iter_mut().find(|n| n.data.kind == "trigger") {
        trig.data.config.insert(
            "lastEmailFrom".to_string(),
            Value::String(email.from.clone()),
        );
        trig.data.config.insert(
            "lastEmailSubject".to_string(),
            Value::String(email.subject.clone()),
        );
        trig.data.config.insert(
            "lastEmailMessageId".to_string(),
            Value::String(email.message_id.clone()),
        );
        trig.data.config.insert(
            "lastEmailAttachments".to_string(),
            Value::String(attach_json),
        );
    }
}

fn record_seen_email(cp: &mut TriggerCheckpoint, id: &str) -> bool {
    if cp.seen_email_ids.iter().any(|existing| existing == id) {
        return false;
    }
    cp.seen_email_ids.push(id.to_string());
    if cp.seen_email_ids.len() > MAX_SEEN_EMAIL_IDS {
        let excess = cp.seen_email_ids.len() - MAX_SEEN_EMAIL_IDS;
        cp.seen_email_ids.drain(0..excess);
    }
    true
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

    /// Starts a workflow's embedded `trigger` node as an independent managed service.
    pub async fn start_workflow_service(
        &self,
        service_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        engine: EngineManager,
        emit: TriggerEventSink,
        overrides: ServiceOverrides,
    ) -> Result<TriggerServiceStatus, String> {
        validate_workflow_graph(&graph)?;
        let parsed = parse_trigger_config(&graph)?;
        let concurrency = overrides.concurrency.unwrap_or(parsed.concurrency);
        let max_concurrent = overrides
            .max_concurrent
            .unwrap_or(parsed.max_concurrent)
            .clamp(1, 32);

        self.start_spec(
            service_id,
            parsed.spec,
            concurrency,
            max_concurrent,
            overrides.run_immediately,
            graph,
            backend,
            engine,
            emit,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_spec(
        &self,
        service_id: String,
        spec: TriggerSpec,
        concurrency: ConcurrencyPolicy,
        max_concurrent: usize,
        run_immediately: bool,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        engine: EngineManager,
        emit: TriggerEventSink,
    ) -> Result<TriggerServiceStatus, String> {
        self.stop_service(&service_id);

        let webhook_port = match &spec {
            TriggerSpec::Webhook { port, .. } | TriggerSpec::EmailWebhook { port, .. } => {
                Some(*port)
            }
            _ => None,
        };
        let interval_minutes = match &spec {
            TriggerSpec::Interval { minutes, .. } => Some(*minutes),
            _ => None,
        };

        let (queue_tx, queue_rx) = if concurrency == ConcurrencyPolicy::Queue {
            let (tx, rx) = mpsc::channel::<(WorkflowGraph, Option<String>)>(SERVICE_QUEUE_CAPACITY);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let parallel_sem = (concurrency == ConcurrencyPolicy::Parallel)
            .then(|| Arc::new(Semaphore::new(max_concurrent.clamp(1, 32))));

        let runtime = Arc::new(ServiceRuntime {
            id: service_id.clone(),
            workflow_name: graph.name.clone(),
            trigger_type: spec.kind_name().to_string(),
            detail: spec.describe(),
            concurrency,
            webhook_port,
            interval_minutes,
            stop_flag: Arc::new(AtomicBool::new(false)),
            stop_notify: Arc::new(Notify::new()),
            active_runs: Arc::new(AtomicUsize::new(0)),
            total_runs: Arc::new(AtomicU64::new(0)),
            failed_runs: Arc::new(AtomicU64::new(0)),
            last_triggered_at: Arc::new(Mutex::new(None)),
            run_seq: Arc::new(AtomicU64::new(0)),
            queue_tx: Mutex::new(queue_tx),
            max_attempts: trigger_max_attempts(&graph),
            parallel_sem,
            endpoint: Mutex::new(None),
        });

        // Pre-bind TCP listener before registering service so bind errors fail fast cleanly.
        let listener_opt = match &spec {
            TriggerSpec::Webhook { host, port, .. }
            | TriggerSpec::EmailWebhook { host, port, .. }
                if *port > 0 =>
            {
                let addr = format!("{host}:{port}");
                let listener = TcpListener::bind(&addr)
                    .await
                    .map_err(|e| format!("Failed to bind trigger listener on {addr}: {e}"))?;
                Some(listener)
            }
            _ => None,
        };

        if let Some(mut rx) = queue_rx {
            let rt_q = runtime.clone();
            let eng_q = engine.clone();
            let emit_q = emit.clone();
            let be_q = backend.clone();
            spawn_async(async move {
                while let Some((next_graph, next_event)) = rx.recv().await {
                    if rt_q.stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    match start_run_tracked(
                        &rt_q,
                        next_graph,
                        be_q.clone(),
                        &eng_q,
                        &emit_q,
                        next_event.as_deref(),
                    ) {
                        Ok((_, done_rx)) => {
                            tokio::select! {
                                _ = done_rx => {}
                                _ = rt_q.stop_notify.notified() => break,
                            }
                        }
                        Err(err) => {
                            if let Some(id) = &next_event {
                                crate::runstore::trigger_requeue(id, 5_000, &err);
                            }
                        }
                    }
                }
            });
        }

        if let Ok(mut guard) = self.services.lock() {
            guard.insert(service_id.clone(), runtime.clone());
        }
        if crate::runstore::enabled() {
            spawn_async(run_event_dispatcher(
                runtime.clone(),
                backend.clone(),
                engine.clone(),
                emit.clone(),
            ));
        }

        let snap = runtime.snapshot();

        if run_immediately {
            let _ =
                dispatch_service_event(&runtime, graph.clone(), backend.clone(), &engine, &emit);
        }

        match spec {
            TriggerSpec::Webhook {
                auth_token,
                signing_secret,
                signature_scheme,
                ..
            } => {
                let rt = runtime.clone();
                let endpoint = webhook_endpoint(
                    auth_token,
                    signing_secret,
                    signature_scheme,
                    rt.clone(),
                    graph,
                    backend,
                    engine,
                    emit,
                );
                rt.set_endpoint(endpoint.clone());
                if let Some(listener) = listener_opt {
                    spawn_async(run_endpoint_listener(listener, rt, endpoint));
                }
            }
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    let _ = dispatch_service_event(
                        &runtime,
                        graph.clone(),
                        backend.clone(),
                        &engine,
                        &emit,
                    );
                }
                let rt = runtime.clone();
                spawn_async(async move {
                    let mut ticker = tokio::time::interval(Duration::from_secs(minutes * 60));
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    ticker.tick().await;
                    while !rt.stop_flag.load(Ordering::SeqCst) {
                        tokio::select! {
                            _ = ticker.tick() => {
                                if rt.stop_flag.load(Ordering::SeqCst) { break; }
                                let _ = dispatch_service_event(&rt, graph.clone(), backend.clone(), &engine, &emit);
                            }
                            _ = rt.stop_notify.notified() => break,
                        }
                    }
                });
            }
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    let _ = dispatch_service_event(
                        &runtime,
                        graph.clone(),
                        backend.clone(),
                        &engine,
                        &emit,
                    );
                }
                let rt = runtime.clone();
                spawn_async(async move {
                    let mut cp = load_checkpoint(&rt.id);
                    while !rt.stop_flag.load(Ordering::SeqCst) {
                        let now = now_epoch_secs();
                        let Some(next_ts) = schedule.next_after(now) else {
                            break;
                        };
                        let wait_secs = next_ts.saturating_sub(now).max(1);
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                            _ = rt.stop_notify.notified() => break,
                        }
                        if rt.stop_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        if cp.last_fired_epoch == Some(next_ts) {
                            continue;
                        }
                        cp.last_fired_epoch = Some(next_ts);
                        save_checkpoint(&rt.id, &cp);
                        let _ = dispatch_service_event(
                            &rt,
                            graph.clone(),
                            backend.clone(),
                            &engine,
                            &emit,
                        );
                    }
                });
            }
            TriggerSpec::Slack {
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_slack_loop(
                        app_token,
                        bot_token,
                        allowed_channels,
                        allowed_users,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::Telegram {
                bot_token,
                allowed_chat_ids,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_telegram_loop(
                        bot_token,
                        allowed_chat_ids,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::EmailWebhook {
                auth_token,
                allowed_senders,
                ..
            } => {
                let rt = runtime.clone();
                let endpoint = email_webhook_endpoint(
                    auth_token,
                    allowed_senders,
                    rt.clone(),
                    graph,
                    backend,
                    engine,
                    emit,
                );
                rt.set_endpoint(endpoint.clone());
                if let Some(listener) = listener_opt {
                    spawn_async(run_endpoint_listener(listener, rt, endpoint));
                }
            }
            TriggerSpec::EmailPollApi {
                url,
                auth_token,
                poll_seconds,
                allowed_senders,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_email_poll_loop(
                        url,
                        auth_token,
                        poll_seconds,
                        allowed_senders,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::EmailImap {
                imap,
                mailbox,
                search_query,
                poll_seconds,
                mark_seen,
                allowed_senders,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_email_imap_loop(
                        imap,
                        mailbox,
                        search_query,
                        poll_seconds,
                        mark_seen,
                        allowed_senders,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
        }

        Ok(snap)
    }

    // --- Backward-compatible Desktop / RPC convenience methods ---

    pub async fn start_webhook(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        port: u16,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        auth_token: Option<String>,
    ) -> Result<String, String> {
        let raw = auth_token.unwrap_or_default();
        let token = validate_trigger_token(&raw, "Webhook")?;
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Queue)?;
        self.start_spec(
            DESKTOP_WEBHOOK_ID.to_string(),
            TriggerSpec::Webhook {
                host: "127.0.0.1".to_string(),
                port,
                auth_token: token,
                signing_secret: None,
                signature_scheme: SignatureScheme::Loors,
            },
            policy,
            limit,
            false,
            graph,
            backend,
            engine,
            emit,
        )
        .await?;
        Ok(format!("http://127.0.0.1:{port}/trigger"))
    }

    pub async fn start_interval(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        minutes: u64,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let mins = minutes.max(1);
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Skip)?;
        self.start_spec(
            DESKTOP_INTERVAL_ID.to_string(),
            TriggerSpec::Interval {
                minutes: mins,
                run_on_start: false,
            },
            policy,
            limit,
            false,
            graph,
            backend,
            engine,
            emit,
        )
        .await?;
        Ok(())
    }

    pub async fn start_cron(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        cron_expr: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let schedule = cron::CronSchedule::parse(&cron_expr)?;
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Skip)?;
        self.start_spec(
            DESKTOP_CRON_ID.to_string(),
            TriggerSpec::Cron {
                schedule,
                run_on_start: false,
            },
            policy,
            limit,
            false,
            graph,
            backend,
            engine,
            emit,
        )
        .await?;
        Ok(())
    }

    pub async fn start_telegram(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        bot_token: String,
        allowed_chat_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let token = expand_env_vars(&bot_token).trim().to_string();
        if token.is_empty() {
            return Err("The Telegram Bot Token is missing in the Trigger node.".to_string());
        }
        let allowed = parse_csv_list(&allowed_chat_id);
        if allowed.is_empty() {
            return Err("The allowed Chat ID is missing in the Telegram Trigger node.".to_string());
        }
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Queue)?;
        self.start_spec(
            DESKTOP_TELEGRAM_ID.to_string(),
            TriggerSpec::Telegram {
                bot_token: token,
                allowed_chat_ids: allowed,
            },
            policy,
            limit,
            false,
            graph,
            backend,
            engine,
            emit,
        )
        .await?;
        Ok(())
    }

    pub async fn start_email_from_graph(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<TriggerServiceStatus, String> {
        let parsed = parse_trigger_config(&graph)?;
        if !matches!(
            parsed.spec,
            TriggerSpec::EmailWebhook { .. }
                | TriggerSpec::EmailPollApi { .. }
                | TriggerSpec::EmailImap { .. }
        ) {
            return Err("The workflow trigger node is not configured for email".into());
        }
        self.start_spec(
            DESKTOP_EMAIL_ID.to_string(),
            parsed.spec,
            parsed.concurrency,
            parsed.max_concurrent,
            false,
            graph,
            backend,
            engine,
            emit,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
fn webhook_endpoint(
    auth_token: String,
    signing_secret: Option<String>,
    signature_scheme: SignatureScheme,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) -> Endpoint {
    Arc::new(move |req: TriggerHttpRequest| {
        let (auth_token, signing_secret) = (auth_token.clone(), signing_secret.clone());
        let signature_scheme = signature_scheme.clone();
        let (runtime, graph, backend, engine, emit) = (
            runtime.clone(),
            graph.clone(),
            backend.clone(),
            engine.clone(),
            emit.clone(),
        );
        Box::pin(async move {
            if req.method != "POST" || req.path != "/trigger" {
                return (405u16, json!({"ok": false, "error": "Use POST /trigger"}));
            }
            let bearer_ok = !auth_token.is_empty()
                && verify_bearer_hmac(&auth_token, req.authorization.as_deref());
            let signature_ok = signing_secret
                .as_deref()
                .is_some_and(|secret| signature_scheme.verify(secret, &req));
            if !(bearer_ok || signature_ok) {
                return (401, json!({"ok": false, "error": "Unauthorized"}));
            }
            let body_text = String::from_utf8_lossy(&req.body).to_string();
            let mut run_graph = graph;
            inject_payload(&mut run_graph, "Webhook Payload", &body_text);
            match dispatch_keyed(
                &runtime,
                run_graph,
                backend,
                &engine,
                &emit,
                req.idempotency_key.as_deref(),
            ) {
                Ok(DispatchResult::Duplicate(event_id)) => (
                    200,
                    json!({"status": "duplicate", "service_id": runtime.id, "event_id": event_id}),
                ),
                Ok(DispatchResult::Started(run_id)) => (
                    200,
                    json!({"status": "triggered", "service_id": runtime.id, "run_id": run_id}),
                ),
                Ok(DispatchResult::Queued) => {
                    (202, json!({"status": "queued", "service_id": runtime.id}))
                }
                Ok(DispatchResult::Skipped) => (
                    409,
                    json!({"status": "skipped", "service_id": runtime.id, "reason": "service busy"}),
                ),
                Err(err) => (503, json!({"status": "error", "error": err})),
            }
        }) as EndpointFuture
    })
}

/// Base URL of the Slack Web API (overridable so tests can talk to a local stand-in).
pub(crate) fn slack_api_base() -> String {
    std::env::var("LOORS_SLACK_API_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://slack.com/api".to_string())
}

/// What a Socket Mode envelope asks of the workflow, when it is something we act on.
#[derive(Debug, PartialEq, Eq)]
struct SlackMessage {
    event_id: String,
    channel: String,
    user: String,
    text: String,
    thread_ts: Option<String>,
}

/// Removes the leading `<@BOT>` mention a user types to address the app.
fn strip_slack_mentions(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = &rest[start..];
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Reads an envelope into a message when it is a mention, a direct message or a slash command.
/// Bot output, edits and every other event type are ignored.
fn parse_slack_envelope(envelope: &Value) -> Option<SlackMessage> {
    let payload = envelope.get("payload")?;
    let get = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    match envelope.get("type").and_then(Value::as_str)? {
        "events_api" => {
            let event = payload.get("event")?;
            let kind = event.get("type").and_then(Value::as_str)?;
            let direct = kind == "message"
                && event.get("channel_type").and_then(Value::as_str) == Some("im");
            if kind != "app_mention" && !direct {
                return None;
            }
            if event.get("bot_id").is_some() || event.get("subtype").is_some() {
                return None;
            }
            let text = strip_slack_mentions(&get(event, "text"));
            let ts = get(event, "ts");
            let thread_ts = Some(get(event, "thread_ts"))
                .filter(|t| !t.is_empty())
                .or_else(|| Some(ts.clone()).filter(|t| !t.is_empty()));
            let event_id = Some(get(payload, "event_id"))
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| get(envelope, "envelope_id"));
            Some(SlackMessage {
                event_id,
                channel: get(event, "channel"),
                user: get(event, "user"),
                text,
                thread_ts,
            })
        }
        "slash_commands" => {
            let text = format!("{} {}", get(payload, "command"), get(payload, "text"))
                .trim()
                .to_string();
            Some(SlackMessage {
                event_id: get(envelope, "envelope_id"),
                channel: get(payload, "channel_id"),
                user: get(payload, "user_id"),
                text,
                thread_ts: None,
            })
        }
        _ => None,
    }
}

/// Fail-closed: whatever lists are configured must all match.
fn slack_sender_allowed(msg: &SlackMessage, channels: &[String], users: &[String]) -> bool {
    let listed =
        |list: &[String], value: &str| list.is_empty() || list.iter().any(|item| item == value);
    (!channels.is_empty() || !users.is_empty())
        && listed(channels, &msg.channel)
        && listed(users, &msg.user)
}

fn slack_run_graph(
    graph: &WorkflowGraph,
    msg: &SlackMessage,
    bot_token: Option<&str>,
) -> WorkflowGraph {
    let mut run_graph = graph.clone();
    if let Some(trig) = run_graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == "trigger")
    {
        let existing = trig
            .data
            .config
            .get("payloadTemplate")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        trig.data.config.insert(
            "payloadTemplate".into(),
            Value::String(merge_trigger_template(&existing, "Slack", &msg.text)),
        );
        trig.data
            .config
            .insert("lastChatId".into(), Value::String(msg.channel.clone()));
    }
    for node in run_graph
        .nodes
        .iter_mut()
        .filter(|n| n.data.kind == "notify")
    {
        let is_slack = node.data.config.get("channel").and_then(Value::as_str) == Some("slack");
        if !is_slack {
            continue;
        }
        let missing = |node: &crate::engine::types::GraphNode, key: &str| {
            node.data
                .config
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        };
        if missing(node, "chatId") {
            node.data
                .config
                .insert("chatId".into(), Value::String(msg.channel.clone()));
        }
        if let (true, Some(token)) = (missing(node, "botToken"), bot_token) {
            node.data
                .config
                .insert("botToken".into(), Value::String(token.to_string()));
        }
        if let (true, Some(ts)) = (missing(node, "threadTs"), msg.thread_ts.as_ref()) {
            node.data
                .config
                .insert("threadTs".into(), Value::String(ts.clone()));
        }
    }
    run_graph
}

/// Asks Slack for a one-use WebSocket URL.
async fn slack_open_connection(
    client: &reqwest::Client,
    app_token: &str,
) -> Result<String, String> {
    let response: Value = client
        .post(format!("{}/apps.connections.open", slack_api_base()))
        .bearer_auth(app_token)
        .send()
        .await
        .map_err(|e| format!("Slack connection request failed: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Slack answered with something unexpected: {e}"))?;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(format!("Slack refused the connection: {reason}"));
    }
    response
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Slack gave no WebSocket URL".to_string())
}

enum SlackSession {
    /// Slack asked for a new connection or the socket closed: reconnect right away.
    Reconnect,
    Stopped,
}

#[allow(clippy::too_many_arguments)]
async fn run_slack_session(
    url: &str,
    bot_token: Option<&str>,
    allowed_channels: &[String],
    allowed_users: &[String],
    runtime: &Arc<ServiceRuntime>,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
) -> Result<SlackSession, String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let (mut socket, _) = tokio_tungstenite::connect_async(url)
        .await
        .map_err(|e| format!("Slack WebSocket failed: {e}"))?;
    loop {
        let frame = tokio::select! {
            frame = socket.next() => frame,
            _ = runtime.stop_notify.notified() => {
                let _ = socket.close(None).await;
                return Ok(SlackSession::Stopped);
            }
        };
        let Some(frame) = frame else {
            return Ok(SlackSession::Reconnect);
        };
        let text = match frame.map_err(|e| format!("Slack WebSocket error: {e}"))? {
            Message::Text(text) => text,
            Message::Close(_) => return Ok(SlackSession::Reconnect),
            _ => continue,
        };
        let Ok(envelope) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match envelope.get("type").and_then(Value::as_str) {
            Some("disconnect") => return Ok(SlackSession::Reconnect),
            Some("hello") | None => continue,
            Some(_) => {}
        }
        let envelope_id = envelope
            .get("envelope_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut acknowledge = true;
        if let Some(msg) = parse_slack_envelope(&envelope) {
            if slack_sender_allowed(&msg, allowed_channels, allowed_users) && !msg.text.is_empty() {
                let run_graph = slack_run_graph(graph, &msg, bot_token);
                // The event id deduplicates Slack's retries of a message it thinks we missed.
                if dispatch_keyed(
                    runtime,
                    run_graph,
                    backend.clone(),
                    engine,
                    emit,
                    Some(&msg.event_id),
                )
                .is_err()
                {
                    acknowledge = false;
                }
            }
        }
        if let (true, Some(id)) = (acknowledge, envelope_id) {
            socket
                .send(Message::Text(json!({ "envelope_id": id }).to_string()))
                .await
                .map_err(|e| format!("Slack acknowledgement failed: {e}"))?;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_slack_loop(
    app_token: String,
    bot_token: Option<String>,
    allowed_channels: Vec<String>,
    allowed_users: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default();
    let mut delay = Duration::from_secs(1);
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let session = async {
            let url = slack_open_connection(&client, &app_token).await?;
            delay = Duration::from_secs(1);
            run_slack_session(
                &url,
                bot_token.as_deref(),
                &allowed_channels,
                &allowed_users,
                &runtime,
                &graph,
                &backend,
                &engine,
                &emit,
            )
            .await
        };
        let outcome = tokio::select! {
            outcome = session => outcome,
            _ = runtime.stop_notify.notified() => break,
        };
        match outcome {
            Ok(SlackSession::Stopped) => break,
            Ok(SlackSession::Reconnect) => continue,
            Err(err) => {
                eprintln!(
                    "[loors-slack:{}] {err}; retrying in {}s",
                    runtime.id,
                    delay.as_secs()
                );
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = runtime.stop_notify.notified() => break,
                }
                delay = (delay * 2).min(Duration::from_secs(60));
            }
        }
    }
}

async fn run_telegram_loop(
    bot_token: String,
    allowed_chat_ids: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()
        .unwrap_or_default();
    let base_url = format!("https://api.telegram.org/bot{bot_token}/getUpdates");
    let mut cp = load_checkpoint(&runtime.id);
    let mut offset = cp.telegram_offset;

    // Drain stale updates only on first boot when no persisted checkpoint exists yet.
    if offset == 0 {
        if let Ok(resp) = client
            .get(&base_url)
            .query(&[("timeout", "0"), ("limit", "50")])
            .send()
            .await
        {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val.get("result").and_then(Value::as_array) {
                    for u in arr {
                        if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                            offset = offset.max(uid + 1);
                        }
                    }
                    if offset > 0 {
                        cp.telegram_offset = offset;
                        save_checkpoint(&runtime.id, &cp);
                    }
                }
            }
        }
    }

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let req = client
            .get(&base_url)
            .query(&[("timeout", "20"), ("offset", &offset.to_string())])
            .send();

        let resp_res = tokio::select! {
            r = req => r,
            _ = runtime.stop_notify.notified() => break,
        };

        let Ok(resp) = resp_res else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
                _ = runtime.stop_notify.notified() => break,
            }
        };
        let Ok(val) = resp.json::<Value>().await else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                _ = runtime.stop_notify.notified() => break,
            }
        };
        let Some(arr) = val.get("result").and_then(Value::as_array) else {
            continue;
        };

        let mut offset_changed = false;
        for u in arr {
            if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                if uid + 1 > offset {
                    offset = uid + 1;
                    offset_changed = true;
                }
            }
            let Some(msg) = u.get("message") else {
                continue;
            };
            let chat_id = msg
                .pointer("/chat/id")
                .and_then(Value::as_i64)
                .map(|i| i.to_string())
                .unwrap_or_default();
            let text = msg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if text.is_empty() || chat_id.is_empty() {
                continue;
            }
            if !allowed_chat_ids.iter().any(|allowed| allowed == &chat_id) {
                continue;
            }

            let mut run_graph = graph.clone();
            if let Some(trig) = run_graph
                .nodes
                .iter_mut()
                .find(|n| n.data.kind == "trigger")
            {
                let existing = trig
                    .data
                    .config
                    .get("payloadTemplate")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let merged =
                    if existing.trim().is_empty() || existing.trim() == "Automatic run on event" {
                        text.clone()
                    } else if existing.contains("{{payload}}") {
                        existing.replace("{{payload}}", &text)
                    } else {
                        format!("{}\n\n[Telegram]:\n{text}", existing.trim())
                    };
                trig.data
                    .config
                    .insert("payloadTemplate".to_string(), Value::String(merged));
                trig.data
                    .config
                    .insert("lastChatId".to_string(), Value::String(chat_id.clone()));
            }
            for n in run_graph.nodes.iter_mut() {
                if n.data.kind == "notify" {
                    let has_chat = n
                        .data
                        .config
                        .get("chatId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_chat {
                        n.data
                            .config
                            .insert("chatId".to_string(), Value::String(chat_id.clone()));
                    }
                    let has_tok = n
                        .data
                        .config
                        .get("botToken")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_tok {
                        n.data
                            .config
                            .insert("botToken".to_string(), Value::String(bot_token.clone()));
                    }
                }
            }

            let _ = dispatch_service_event(&runtime, run_graph, backend.clone(), &engine, &emit);
        }

        if offset_changed {
            cp.telegram_offset = offset;
            save_checkpoint(&runtime.id, &cp);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn email_webhook_endpoint(
    auth_token: String,
    allowed_senders: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) -> Endpoint {
    let checkpoint = Arc::new(Mutex::new(load_checkpoint(&runtime.id)));
    Arc::new(move |req: TriggerHttpRequest| {
        let (auth_token, allowed_senders) = (auth_token.clone(), allowed_senders.clone());
        let (runtime, graph, backend, engine, emit) = (
            runtime.clone(),
            graph.clone(),
            backend.clone(),
            engine.clone(),
            emit.clone(),
        );
        let checkpoint = checkpoint.clone();
        Box::pin(async move {
            if req.method != "POST" || !matches!(req.path.as_str(), "/email" | "/trigger") {
                return (405u16, json!({"ok": false, "error": "Use POST /email"}));
            }
            if !verify_bearer_hmac(&auth_token, req.authorization.as_deref()) {
                return (401, json!({"ok": false, "error": "Unauthorized"}));
            }
            let Ok(val) = serde_json::from_slice::<Value>(&req.body) else {
                return (
                    400,
                    json!({"ok": false, "error": "Expected JSON email payload"}),
                );
            };
            let ws = resolve_trigger_workspace(&graph);
            let Some(mut email) = parse_email_json(&val) else {
                return (
                    400,
                    json!({"ok": false, "error": "Missing email fields (from/subject/body)"}),
                );
            };
            if !sender_allowed(&email.from, &allowed_senders) {
                return (
                    403,
                    json!({"ok": false, "error": "Sender not in allowed list"}),
                );
            }
            {
                let Ok(mut cp) = checkpoint.lock() else {
                    return (
                        503,
                        json!({"status": "error", "error": "checkpoint unavailable"}),
                    );
                };
                if !record_seen_email(&mut cp, &email.message_id) {
                    return (
                        200,
                        json!({"status": "duplicate", "message_id": email.message_id}),
                    );
                }
                email.attachments = save_json_email_attachments(&val, &email.message_id, &ws);
                save_checkpoint(&runtime.id, &cp);
            }
            let mut run_graph = graph;
            inject_email(&mut run_graph, &email);
            match dispatch_service_event(&runtime, run_graph, backend, &engine, &emit) {
                Ok(DispatchResult::Duplicate(_)) => (
                    200,
                    json!({"status": "duplicate", "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Started(run_id)) => (
                    200,
                    json!({"status": "triggered", "service_id": runtime.id, "run_id": run_id, "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Queued) => (
                    202,
                    json!({"status": "queued", "service_id": runtime.id, "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Skipped) => (
                    409,
                    json!({"status": "skipped", "service_id": runtime.id, "reason": "service busy"}),
                ),
                Err(err) => (503, json!({"status": "error", "error": err})),
            }
        }) as EndpointFuture
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_email_poll_loop(
    url: String,
    auth_token: Option<String>,
    poll_seconds: u64,
    allowed_senders: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25))
        .build()
        .unwrap_or_default();
    let mut cp = load_checkpoint(&runtime.id);

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let mut req = client.get(&url);
        if let Some(ref token) = auth_token {
            req = req.bearer_auth(token);
        }
        let resp_res = tokio::select! {
            r = req.send() => r,
            _ = runtime.stop_notify.notified() => break,
        };
        if let Ok(resp) = resp_res {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>().await {
                    let items: Vec<&Value> = if let Some(arr) = val.as_array() {
                        arr.iter().collect()
                    } else if let Some(arr) = val
                        .get("messages")
                        .or_else(|| val.get("value"))
                        .or_else(|| val.get("items"))
                        .and_then(Value::as_array)
                    {
                        arr.iter().collect()
                    } else {
                        Vec::new()
                    };

                    let ws = resolve_trigger_workspace(&graph);
                    let mut dirty = false;
                    for item in items.into_iter().take(100) {
                        let Some(mut email) = parse_email_json(item) else {
                            continue;
                        };
                        if !sender_allowed(&email.from, &allowed_senders) {
                            continue;
                        }
                        if !record_seen_email(&mut cp, &email.message_id) {
                            continue;
                        }
                        email.attachments =
                            save_json_email_attachments(item, &email.message_id, &ws);
                        dirty = true;
                        let mut run_graph = graph.clone();
                        inject_email(&mut run_graph, &email);
                        let _ = dispatch_service_event(
                            &runtime,
                            run_graph,
                            backend.clone(),
                            &engine,
                            &emit,
                        );
                    }
                    if dirty {
                        save_checkpoint(&runtime.id, &cp);
                    }
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(poll_seconds)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_email_imap_loop(
    imap: crate::email::ImapConfig,
    mailbox: String,
    search_query: String,
    poll_seconds: u64,
    mark_seen: bool,
    allowed_senders: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let mut cp = load_checkpoint(&runtime.id);
    let ws = resolve_trigger_workspace(&graph);
    let attach_dir = ws.join(".loors").join("inbox");
    let mut poll_cursor = 0;

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let fetch_fut = crate::email::fetch_imap_messages(
            &imap,
            &mailbox,
            &search_query,
            25,
            mark_seen,
            &attach_dir,
            &ws,
            Some(&mut poll_cursor),
            |from, id| {
                sender_allowed(from, &allowed_senders)
                    && !cp.seen_email_ids.iter().any(|seen| seen == id)
            },
        );
        let fetched = tokio::select! {
            res = fetch_fut => res,
            _ = runtime.stop_notify.notified() => break,
        };
        if let Ok(messages) = fetched {
            let mut dirty = false;
            for item in messages {
                if !record_seen_email(&mut cp, &item.message_id) {
                    continue;
                }
                dirty = true;
                let email = ParsedEmail {
                    message_id: item.message_id,
                    from: item.from,
                    to: item.to,
                    subject: item.subject,
                    body: item.body,
                    attachments: item.attachments,
                };
                let mut run_graph = graph.clone();
                inject_email(&mut run_graph, &email);
                let _ =
                    dispatch_service_event(&runtime, run_graph, backend.clone(), &engine, &emit);
            }
            if dirty {
                save_checkpoint(&runtime.id, &cp);
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(poll_seconds)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
    }
}

#[cfg(test)]
mod tests;
