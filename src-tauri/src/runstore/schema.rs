#![allow(unused_imports)]

use super::*;
use crate::engine::types::{EngineEvent, RunCheckpoint};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
#[cfg(not(test))]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) const SCHEMA_VERSION: i64 = 9;
/// A run is not resumed automatically more often than this (guards against a run that crashes the process).
pub const MAX_RESUME_ATTEMPTS: u32 = 3;
/// A checkpoint larger than this is skipped (the run keeps going, it just cannot resume from it).
pub(super) const MAX_CHECKPOINT_BYTES: usize = 64 * 1024 * 1024;
pub(super) const QUEUE_CAPACITY: usize = 8192;
pub(super) const BATCH_MAX: usize = 256;
/// Longest string kept in a single event field.
pub(super) const MAX_FIELD_CHARS: usize = 16 * 1024;
/// Past this many events in one run, only `node_log` events are dropped.
pub(super) const MAX_EVENTS_PER_RUN: u64 = 20_000;
pub(super) const DEFAULT_RETENTION_DAYS: u64 = 30;
pub(super) const MAX_PAGE: usize = 200;
pub(super) const MAX_EVENT_PAGE: usize = 1000;

pub(super) static DROPPED_EVENTS: AtomicU64 = AtomicU64::new(0);

pub(super) enum Msg {
    Event(StoredEvent),
    /// The exact graph a run started with (needed to resume it later).
    Graph {
        run_id: String,
        hash: String,
        json: String,
    },
    /// One model call with its tokens and estimated cost.
    Usage(UsageRecord),
    /// A checkpoint is waiting in the shared `pending` map.
    Wake,
    /// Replies once everything queued before it has been committed (tests, shutdown).
    Barrier(mpsc::Sender<()>),
}

/// One model call made by a run.
#[derive(Debug, Clone)]
pub struct UsageRecord {
    pub run_id: String,
    pub node_id: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost_microusd: u64,
    pub ts_ms: u64,
}

/// A spending limit. `scope` is `global` or `workflow:<name>`; `period` is `day`, `month` (both UTC)
/// or `total`. Costs are estimates from the built-in price list; local models cost 0.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BudgetRow {
    pub id: i64,
    pub scope: String,
    pub period: String,
    pub limit_microusd: u64,
    pub alert_pct: u32,
    pub spent_microusd: u64,
    pub period_start_ms: u64,
    /// Spending reached `alert_pct` of the limit.
    pub alerting: bool,
    /// Spending reached the limit: new model calls in this scope are refused.
    pub exceeded: bool,
}

pub(super) struct StoredEvent {
    pub(super) run_id: String,
    pub(super) ts_ms: u64,
    pub(super) kind: String,
    pub(super) node_id: Option<String>,
    pub(super) payload: Value,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    pub run_id: String,
    pub workflow_name: String,
    /// `running`, `waiting_human`, `completed`, `failed`, `exhausted`, `cancelled` or `interrupted`.
    pub status: String,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub summary: String,
    pub total_iterations: u32,
    /// How many times the run was continued from a checkpoint after an interruption.
    pub resume_attempts: u32,
}

/// A Human Gate kept in the history so it survives a restart: the question, the absolute
/// deadline and, once somebody answers, the decision.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GateRow {
    pub request_id: String,
    pub run_id: String,
    pub node_id: String,
    pub node_title: String,
    pub iteration: u32,
    pub message: String,
    pub preview: String,
    pub channels: Vec<String>,
    pub created_ms: u64,
    /// Absolute time after which the gate expires; `None` waits forever.
    pub deadline_ms: Option<u64>,
    /// `pending` (waiting for an answer), `decided` (answered, the node has not consumed it yet)
    /// or `closed` (the node finished; `outcome` says how).
    pub status: String,
    pub approved: Option<bool>,
    pub feedback: Option<String>,
    pub channel: Option<String>,
    pub decided_by: Option<String>,
    pub decided_ms: Option<u64>,
    pub outcome: Option<String>,
    /// JSON Schema of the form the reviewer fills in; `None` for a plain approve/reject gate.
    pub form_schema: Option<Value>,
    /// What the form was pre-filled with.
    pub form_initial: Option<Value>,
    /// What the reviewer submitted.
    pub form_data: Option<Value>,
    /// The person who started the run may not decide this gate.
    pub four_eyes: bool,
    /// When the SLA reminder / escalation went out (each at most once, even across restarts).
    pub reminded_ms: Option<u64>,
    pub escalated_ms: Option<u64>,
}

/// What the engine knows when a gate node starts waiting.
#[derive(Debug, Clone)]
pub struct NewGate {
    pub request_id: String,
    pub run_id: String,
    pub node_id: String,
    pub node_title: String,
    pub iteration: u32,
    pub message: String,
    pub preview: String,
    pub channels: Vec<String>,
    /// How long the gate may wait, counted from the first time it was opened.
    pub timeout_ms: Option<u64>,
    pub form_schema: Option<Value>,
    pub form_initial: Option<Value>,
    pub four_eyes: bool,
    /// Absolute expiry computed by the caller (for example in working time); replaces `timeout_ms`.
    pub deadline_ms: Option<u64>,
}

/// One event received by a trigger service (webhook call, schedule tick, chat message, email),
/// kept until its run has finished so nothing is lost if the process stops.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TriggerEventRow {
    pub id: String,
    pub service_id: String,
    /// `webhook`, `interval`, `cron`, `telegram`, `email`...
    pub source: String,
    pub idempotency_key: Option<String>,
    /// `dispatching` (being handed to the engine), `queued` (waiting, possibly for a retry),
    /// `running`, `done`, `skipped` (service was busy), `dead` (dead-letter queue: failed for
    /// good, waiting for a person) or `discarded`.
    pub status: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub created_ms: u64,
    pub next_attempt_ms: u64,
    pub run_id: Option<String>,
    pub last_error: Option<String>,
    pub finished_ms: Option<u64>,
    pub payload_bytes: u64,
}

/// Result of [`RunStore::enqueue_trigger_event`].
#[derive(Debug, Clone, PartialEq)]
pub struct EnqueuedEvent {
    pub id: String,
    /// An event with the same idempotency key was already stored: nothing new was queued.
    pub duplicate: bool,
}

/// An event taken from the queue for dispatching.
#[derive(Debug, Clone)]
pub struct ClaimedEvent {
    pub id: String,
    pub graph_json: String,
}

/// Largest event payload kept; bigger ones are processed without being stored.
pub const MAX_TRIGGER_EVENT_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn retry_backoff_ms(attempts: u32) -> i64 {
    (30_000_i64.saturating_mul(1_i64 << attempts.saturating_sub(1).min(10))).min(900_000)
}

#[derive(Debug)]
pub struct RunStore {
    pub(super) tx: SyncSender<Msg>,
    pub(super) path: PathBuf,
    /// Latest checkpoint per run, not yet on disk. A newer checkpoint replaces an older one
    /// that has not been written, so slow disks never build up a backlog of large snapshots.
    pub(super) pending: Arc<Mutex<HashMap<String, PendingCheckpoint>>>,
}

#[derive(Debug)]
pub(super) struct PendingCheckpoint {
    pub(super) step: u32,
    pub(super) next_node: Option<String>,
    pub(super) payload: String,
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The process-wide store, opened on first use. `None` when disabled or unavailable.
pub fn global() -> Option<&'static RunStore> {
    // Unit tests never touch the real history: they pass a store explicitly (see `with_store`).
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    global_store()
}

#[cfg(not(test))]
pub(super) fn global_store() -> Option<&'static RunStore> {
    static STORE: OnceLock<Option<RunStore>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            if std::env::var("LOORS_RUN_STORE").is_ok_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "off" | "0" | "false"
                )
            }) {
                return None;
            }
            let path = crate::loors_data_dir().join("loors.db");
            match RunStore::open(&path) {
                Ok(store) => Some(store),
                Err(err) => {
                    eprintln!("Run history disabled: {err}");
                    None
                }
            }
        })
        .as_ref()
}

#[cfg(test)]
tokio::task_local! {
    static STORE_OVERRIDE: Arc<RunStore>;
}

/// Runs `fut` with `store` as the history target instead of the process-wide one (tests only).
#[cfg(test)]
pub(crate) async fn with_store<F: std::future::Future>(store: Arc<RunStore>, fut: F) -> F::Output {
    STORE_OVERRIDE.scope(store, fut).await
}

/// The store a test installed with [`with_store`], so work spawned from the test can use it too.
#[cfg(test)]
pub(crate) fn current_override() -> Option<Arc<RunStore>> {
    STORE_OVERRIDE.try_with(|store| store.clone()).ok()
}

pub(crate) fn with_current<R>(f: impl FnOnce(&RunStore) -> R) -> Option<R> {
    #[cfg(test)]
    {
        let mut f = Some(f);
        if let Ok(result) = STORE_OVERRIDE.try_with(|store| (f.take().expect("called once"))(store))
        {
            return Some(result);
        }
        global().map(f.take().expect("not consumed by the override"))
    }
    #[cfg(not(test))]
    global().map(f)
}

/// The run a piece of work belongs to, so model calls can be attributed to it.
pub(crate) struct RunScope {
    pub(super) run_id: String,
    pub(super) node: Mutex<String>,
}

tokio::task_local! {
    static RUN_SCOPE: Arc<RunScope>;
}

/// Runs `fut` as part of run `run_id` (work spawned onto other tasks is not attributed).
pub(crate) async fn with_run_scope<F: std::future::Future>(run_id: String, fut: F) -> F::Output {
    RUN_SCOPE
        .scope(
            Arc::new(RunScope {
                run_id,
                node: Mutex::new(String::new()),
            }),
            fut,
        )
        .await
}

/// Tells the scope which node is running now.
pub(crate) fn set_current_node(node_id: &str) {
    let _ = RUN_SCOPE.try_with(|scope| {
        if let Ok(mut node) = scope.node.lock() {
            node.clear();
            node.push_str(node_id);
        }
    });
}

pub(super) fn current_run() -> Option<(String, String)> {
    RUN_SCOPE
        .try_with(|scope| {
            (
                scope.run_id.clone(),
                scope.node.lock().map(|n| n.clone()).unwrap_or_default(),
            )
        })
        .ok()
}

/// Attributes one model call to the run that is executing (if any).
pub fn record_usage(model: &str, prompt_tokens: u64, completion_tokens: u64, cost_microusd: u64) {
    let Some((run_id, node_id)) = current_run() else {
        return;
    };
    with_current(|store| {
        store.record_usage(UsageRecord {
            run_id,
            node_id,
            model: model.to_string(),
            prompt_tokens,
            completion_tokens,
            cost_microusd,
            ts_ms: now_ms(),
        })
    });
}

/// `Err` with the reason when a budget that applies to the current run is used up. Also raises
/// the 80 % style alert once per period. Always `Ok` outside a run or with the history disabled.
pub fn check_budgets() -> Result<(), String> {
    let Some((run_id, _)) = current_run() else {
        return Ok(());
    };
    match with_current(|store| store.check_budgets(&run_id)) {
        Some(Err(reason)) => Err(reason),
        _ => Ok(()),
    }
}

/// Whether run history (and therefore checkpointing) is active.
pub fn enabled() -> bool {
    with_current(|_| ()).is_some()
}

/// Mirrors one engine event into the history. Cheap and non-blocking; a no-op when disabled.
pub fn record_event(ev: &EngineEvent) {
    with_current(|store| store.record(ev));
}

/// Stores the graph a run started with, so it can be resumed against exactly that graph.
pub fn record_graph(run_id: &str, hash: &str, json: String) {
    with_current(|store| store.record_graph(run_id, hash, json));
}

/// Stores the latest checkpoint of a run (see [`RunStore::record_checkpoint`]).
pub fn record_checkpoint(run_id: &str, step: u32, next_node: Option<&str>, payload: String) {
    with_current(|store| store.record_checkpoint(run_id, step, next_node, payload));
}

/// See [`RunStore::open_gate`]. `None` when the history is disabled; `Some(Err)` if it failed.
pub fn gate_open(gate: &NewGate) -> Option<Result<GateRow, String>> {
    with_current(|store| store.open_gate(gate))
}

/// See [`RunStore::decide_gate`].
pub fn gate_decide(
    request_id: &str,
    approved: bool,
    feedback: Option<&str>,
    channel: Option<&str>,
    decided_by: Option<&str>,
    data: Option<&Value>,
) {
    with_current(|store| {
        if let Err(err) =
            store.decide_gate_with_data(request_id, approved, feedback, channel, decided_by, data)
        {
            eprintln!("Could not store the gate decision: {err}");
        }
    });
}

/// See [`RunStore::set_run_starter`]. Failures are not worth stopping a run for.
pub fn run_started_by(run_id: &str, started_by: &str) {
    with_current(|store| {
        if let Err(err) = store.set_run_starter(run_id, started_by) {
            eprintln!("Could not store who started the run: {err}");
        }
    });
}

/// See [`RunStore::mark_gate_sla`]. Without a history every caller counts as the first.
pub fn gate_sla_mark(request_id: &str, stage: &str) -> bool {
    with_current(|store| store.mark_gate_sla(request_id, stage).unwrap_or(true)).unwrap_or(true)
}

/// See [`RunStore::close_gate`].
pub fn gate_close(request_id: &str, outcome: &str) {
    with_current(|store| {
        if let Err(err) = store.close_gate(request_id, outcome) {
            eprintln!("Could not close the gate: {err}");
        }
    });
}

/// See [`RunStore::enqueue_trigger_event`]. `None` when the history is disabled.
pub fn trigger_enqueue(
    service_id: &str,
    source: &str,
    key: Option<&str>,
    graph_json: &str,
    max_attempts: u32,
) -> Option<Result<EnqueuedEvent, String>> {
    with_current(|store| {
        store.enqueue_trigger_event(service_id, source, key, graph_json, max_attempts)
    })
}

pub(super) fn log_store_error<T>(what: &str, res: Result<T, String>) {
    if let Err(err) = res {
        eprintln!("Could not update the trigger queue ({what}): {err}");
    }
}

/// See [`RunStore::trigger_event_started`].
pub fn trigger_started(id: &str, run_id: &str) {
    with_current(|store| log_store_error("start", store.trigger_event_started(id, run_id)));
}

/// See [`RunStore::trigger_event_requeue`].
pub fn trigger_requeue(id: &str, delay_ms: u64, reason: &str) {
    with_current(|store| {
        log_store_error("requeue", store.trigger_event_requeue(id, delay_ms, reason))
    });
}

/// See [`RunStore::trigger_event_skipped`].
pub fn trigger_skipped(id: &str, reason: &str) {
    with_current(|store| log_store_error("skip", store.trigger_event_skipped(id, reason)));
}

/// Number of events dropped because the writer queue was full.
pub fn dropped_events() -> u64 {
    DROPPED_EVENTS.load(Ordering::Relaxed)
}
