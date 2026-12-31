//! Trigger settings, service status and the checkpoint each service keeps on disk.

use super::telegram::TelegramSchedule;

use super::cron;
use super::http::{Endpoint, SignatureScheme};
use crate::engine::types::EngineEvent;
use crate::engine::types::NodeKind;
use crate::engine::WorkflowGraph;
use crate::secrets::expand_env_vars;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Notify, Semaphore};

pub type TriggerEventSink = Arc<dyn Fn(String, EngineEvent) + Send + Sync>;

pub(super) const MAX_WEBHOOK_BODY_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_SEEN_EMAIL_IDS: usize = 1000;
pub(super) const SERVICE_QUEUE_CAPACITY: usize = 64;

pub(super) const DESKTOP_WEBHOOK_ID: &str = "desktop-webhook";
pub(super) const DESKTOP_INTERVAL_ID: &str = "desktop-interval";
pub(super) const DESKTOP_CRON_ID: &str = "desktop-cron";
pub(super) const DESKTOP_TELEGRAM_ID: &str = "desktop-telegram";
pub(super) const DESKTOP_EMAIL_ID: &str = "desktop-email";
pub(super) const DESKTOP_SLACK_ID: &str = "desktop-slack";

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
    /// Why the service is not receiving anything, once it has failed twice in a row.
    pub last_error: Option<String>,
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
        schedule: TelegramSchedule,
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
                allowed_chat_ids,
                schedule,
                ..
            } => {
                let every = match schedule.minutes {
                    0 => String::new(),
                    minutes => format!(", and every {minutes}m"),
                };
                format!("telegram ({} chat(s){every})", allowed_chat_ids.len())
            }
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
pub(super) struct TriggerCheckpoint {
    #[serde(default)]
    pub(super) telegram_offset: i64,
    #[serde(default)]
    pub(super) seen_email_ids: Vec<String>,
    #[serde(default)]
    pub(super) last_fired_epoch: Option<u64>,
}

pub(super) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) fn safe_checkpoint_name(service_id: &str) -> String {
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

pub(super) fn checkpoint_path(service_id: &str) -> PathBuf {
    crate::paths::loors_data_dir()
        .join("trigger_state")
        .join(format!("{}.json", safe_checkpoint_name(service_id)))
}

pub(super) fn load_checkpoint(service_id: &str) -> TriggerCheckpoint {
    let path = checkpoint_path(service_id);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<TriggerCheckpoint>(&raw).ok())
        .unwrap_or_default()
}

pub(super) fn save_checkpoint(service_id: &str, cp: &TriggerCheckpoint) {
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

pub(super) fn validate_trigger_token(raw: &str, label: &str) -> Result<String, String> {
    let expanded = expand_env_vars(raw).trim().to_string();
    if expanded.len() >= 32 && expanded.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(expanded)
    } else {
        Err(format!(
            "{label} requires an authentication token of at least 32 printable ASCII characters (supports ${{ENV_VAR}})"
        ))
    }
}

pub(super) fn validate_email_poll_url(raw: &str) -> Result<String, String> {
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

pub(super) fn cfg_str(cfg: &HashMap<String, Value>, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = cfg.get(*k).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
    }
    String::new()
}

pub(super) fn cfg_u64(cfg: &HashMap<String, Value>, keys: &[&str], default: u64) -> u64 {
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

pub(super) fn cfg_bool(cfg: &HashMap<String, Value>, keys: &[&str], default: bool) -> bool {
    for k in keys {
        if let Some(v) = cfg.get(*k).and_then(Value::as_bool) {
            return v;
        }
    }
    default
}

pub(super) fn parse_csv_list(raw: &str) -> Vec<String> {
    expand_env_vars(raw)
        .split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Attempts per event before it goes to the dead-letter queue: the trigger node's `maxAttempts`,
/// else `LOORS_TRIGGER_MAX_ATTEMPTS`, else 1 (a failed run is never repeated unless asked).
pub(super) fn trigger_max_attempts(graph: &WorkflowGraph) -> u32 {
    let from_node = graph
        .nodes
        .iter()
        .find(|node| node.data.kind == NodeKind::Trigger)
        .map(|node| cfg_u64(&node.data.config, &["maxAttempts"], 0))
        .filter(|n| *n > 0);
    let from_env = std::env::var("LOORS_TRIGGER_MAX_ATTEMPTS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());
    from_node.or(from_env).unwrap_or(1).clamp(1, 10) as u32
}

pub(super) fn trigger_concurrency(
    graph: &WorkflowGraph,
    default_concurrency: ConcurrencyPolicy,
) -> Result<(ConcurrencyPolicy, usize), String> {
    let Some(node) = graph
        .nodes
        .iter()
        .find(|node| node.data.kind == NodeKind::Trigger)
    else {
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

pub(super) type QueuedWorkflow = (WorkflowGraph, Option<String>);

pub(super) struct ServiceRuntime {
    pub(super) id: String,
    pub(super) workflow_name: String,
    pub(super) trigger_type: String,
    pub(super) detail: String,
    pub(super) concurrency: ConcurrencyPolicy,
    pub(super) webhook_port: Option<u16>,
    pub(super) interval_minutes: Option<u64>,
    pub(super) stop_flag: Arc<AtomicBool>,
    pub(super) stop_notify: Arc<Notify>,
    pub(super) active_runs: Arc<AtomicUsize>,
    pub(super) total_runs: Arc<AtomicU64>,
    pub(super) failed_runs: Arc<AtomicU64>,
    pub(super) last_triggered_at: Arc<Mutex<Option<u64>>>,
    /// Failed attempts in a row to ask for new messages, and the reason of the last one.
    pub(super) poll_failures: Mutex<(u32, String)>,
    pub(super) run_seq: Arc<AtomicU64>,
    pub(super) queue_tx: Mutex<Option<mpsc::Sender<QueuedWorkflow>>>,
    /// How many times a failed run is tried before its event goes to the dead-letter queue.
    pub(super) max_attempts: u32,
    pub(super) parallel_sem: Option<Arc<Semaphore>>,
    /// HTTP entry point of webhook-style services (also reachable as `/webhooks/<id>` on `serve`).
    pub(super) endpoint: Mutex<Option<Endpoint>>,
}

impl ServiceRuntime {
    pub(super) fn set_endpoint(&self, endpoint: Endpoint) {
        if let Ok(mut slot) = self.endpoint.lock() {
            *slot = Some(endpoint);
        }
    }

    /// Notes how an attempt to ask for new messages went, for the status and the server's log.
    pub(super) fn note_poll(&self, outcome: Result<(), String>) {
        let Ok(mut failures) = self.poll_failures.lock() else {
            return;
        };
        match outcome {
            Ok(()) => *failures = (0, String::new()),
            Err(reason) => {
                if failures.1 != reason {
                    log::warn!("trigger {}: {reason}", self.id);
                }
                *failures = (failures.0.saturating_add(1), reason);
            }
        }
    }

    pub(super) fn snapshot(&self) -> TriggerServiceStatus {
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
            last_error: self
                .poll_failures
                .lock()
                .ok()
                // A single one is often a network hiccup.
                .filter(|failures| failures.0 >= 2)
                .map(|failures| failures.1.clone()),
            running: !self.stop_flag.load(Ordering::SeqCst),
        }
    }

    pub(super) fn stop(&self) {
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
