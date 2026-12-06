//! Persistent run history.
//!
//! Every engine event of every run (desktop, `serve`, `up`/`daemon` services) is mirrored
//! into a SQLite database at `<data-dir>/loors.db`. Writes happen on a dedicated thread, so
//! the engine never waits on the disk; if the queue overflows the event is dropped and
//! counted instead of blocking the run.
//!
//! The history is the foundation for the control tower (list/inspect past runs), replay and
//! cost reporting. It is deliberately append-only and schema-versioned (`PRAGMA user_version`).
//!
//! Environment:
//! - `LOORS_RUN_STORE=off` disables the store entirely.
//! - `LOORS_RUN_RETENTION_DAYS` (default 30, `0` keeps everything) prunes old runs at startup.

mod gates;
mod trigger_events;
mod usage;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
#[cfg(not(test))]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::types::{EngineEvent, RunCheckpoint};

const SCHEMA_VERSION: i64 = 9;
/// A run is not resumed automatically more often than this (guards against a run that crashes the process).
pub const MAX_RESUME_ATTEMPTS: u32 = 3;
/// A checkpoint larger than this is skipped (the run keeps going, it just cannot resume from it).
const MAX_CHECKPOINT_BYTES: usize = 64 * 1024 * 1024;
const QUEUE_CAPACITY: usize = 8192;
const BATCH_MAX: usize = 256;
/// Longest string kept in a single event field.
const MAX_FIELD_CHARS: usize = 16 * 1024;
/// Past this many events in one run, only `node_log` events are dropped.
const MAX_EVENTS_PER_RUN: u64 = 20_000;
const DEFAULT_RETENTION_DAYS: u64 = 30;
const MAX_PAGE: usize = 200;
const MAX_EVENT_PAGE: usize = 1000;

static DROPPED_EVENTS: AtomicU64 = AtomicU64::new(0);

enum Msg {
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

struct StoredEvent {
    run_id: String,
    ts_ms: u64,
    kind: String,
    node_id: Option<String>,
    payload: Value,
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

fn retry_backoff_ms(attempts: u32) -> i64 {
    (30_000_i64.saturating_mul(1_i64 << attempts.saturating_sub(1).min(10))).min(900_000)
}

#[derive(Debug)]
pub struct RunStore {
    tx: SyncSender<Msg>,
    path: PathBuf,
    /// Latest checkpoint per run, not yet on disk. A newer checkpoint replaces an older one
    /// that has not been written, so slow disks never build up a backlog of large snapshots.
    pending: Arc<Mutex<HashMap<String, PendingCheckpoint>>>,
}

#[derive(Debug)]
struct PendingCheckpoint {
    step: u32,
    next_node: Option<String>,
    payload: String,
}

fn now_ms() -> u64 {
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
fn global_store() -> Option<&'static RunStore> {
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
    run_id: String,
    node: Mutex<String>,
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

fn current_run() -> Option<(String, String)> {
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

fn log_store_error<T>(what: &str, res: Result<T, String>) {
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

impl RunStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        }
        let conn = open_rw(path)?;
        migrate(&conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        let retention_days = std::env::var("LOORS_RUN_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_RETENTION_DAYS);
        mark_orphaned_runs(&conn);
        prune(&conn, retention_days);

        let (tx, rx) = mpsc::sync_channel::<Msg>(QUEUE_CAPACITY);
        let pending: Arc<Mutex<HashMap<String, PendingCheckpoint>>> = Arc::default();
        let writer_pending = pending.clone();
        let otlp = crate::otlp::OtlpConfig::from_env()
            .and_then(|config| crate::otlp::start_exporter(config, path.to_path_buf()));
        std::thread::Builder::new()
            .name("loors-run-store".into())
            .spawn(move || writer_loop(conn, rx, writer_pending, otlp))
            .map_err(|e| format!("Could not start the run history writer: {e}"))?;
        Ok(Self {
            tx,
            path: path.to_path_buf(),
            pending,
        })
    }

    #[cfg(test)]
    pub(crate) fn path_for_tests(&self) -> &Path {
        &self.path
    }

    pub fn record(&self, ev: &EngineEvent) {
        let Some(stored) = to_stored(ev) else { return };
        match self.tx.try_send(Msg::Event(stored)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn record_graph(&self, run_id: &str, hash: &str, json: String) {
        let msg = Msg::Graph {
            run_id: run_id.to_string(),
            hash: hash.to_string(),
            json,
        };
        if self.tx.try_send(msg).is_err() {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Keeps `payload` (a serialized `RunCheckpoint`) as the latest checkpoint of the run.
    /// It replaces any checkpoint of that run that has not been written yet.
    pub fn record_checkpoint(
        &self,
        run_id: &str,
        step: u32,
        next_node: Option<&str>,
        payload: String,
    ) {
        if payload.len() > MAX_CHECKPOINT_BYTES {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(
                run_id.to_string(),
                PendingCheckpoint {
                    step,
                    next_node: next_node.map(str::to_string),
                    payload,
                },
            );
        }
        // If the queue is full the writer is busy and drains `pending` after its batch anyway.
        let _ = self.tx.try_send(Msg::Wake);
    }

    /// The latest stored checkpoint of a run, if it has one.
    pub fn latest_checkpoint(&self, run_id: &str) -> Result<Option<RunCheckpoint>, String> {
        let conn = open_ro(&self.path)?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT payload FROM checkpoints WHERE run_id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        payload
            .map(|text| RunCheckpoint::from_json(&text))
            .transpose()
    }

    /// Interrupted runs that have a checkpoint with a node left to run and have not used up their
    /// resume attempts, oldest first.
    pub fn resumable_runs(&self) -> Result<Vec<RunRow>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare(&format!(
                "{RUN_SELECT} WHERE status = 'interrupted' AND resume_attempts < ?1
                 AND EXISTS (SELECT 1 FROM checkpoints c WHERE c.run_id = runs.run_id AND c.next_node IS NOT NULL)
                 ORDER BY started_at_ms"
            ))
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![MAX_RESUME_ATTEMPTS as i64], run_row)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    /// Takes ownership of an interrupted run before resuming it. Only one process can win this,
    /// so two services sharing a data directory never resume the same run twice.
    ///
    /// With `include_finished` (a person asked for a replay) runs that ended `failed`, `exhausted`
    /// or `cancelled` can be claimed too; they keep their checkpoint for exactly this purpose.
    pub fn claim_for_resume(&self, run_id: &str, include_finished: bool) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "UPDATE runs SET status = 'running', finished_at_ms = NULL, summary = '', owner_pid = ?2,
                 resume_attempts = resume_attempts + 1
                 WHERE run_id = ?1 AND (status = 'interrupted' OR (?3 AND status IN ('failed','exhausted','cancelled')))",
                params![run_id, std::process::id() as i64, include_finished],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Records why an interrupted run was not resumed, leaving it `interrupted` for a person to decide.
    pub fn note_not_resumed(&self, run_id: &str, reason: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute(
            "UPDATE runs SET summary = ?2 WHERE run_id = ?1 AND status = 'interrupted'",
            params![run_id, reason],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// The graph a run started with: `(sha256 hex, graph JSON)`.
    pub fn run_graph(&self, run_id: &str) -> Result<Option<(String, String)>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(
            "SELECT graph_hash, graph FROM run_graphs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)
    }

    /// Blocks until everything queued so far is on disk.
    pub fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        if self.tx.send(Msg::Barrier(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(10));
        }
    }

    pub fn list_runs(
        &self,
        limit: usize,
        offset: usize,
        status: Option<&str>,
    ) -> Result<Vec<RunRow>, String> {
        let conn = open_ro(&self.path)?;
        let limit = limit.clamp(1, MAX_PAGE) as i64;
        let offset = offset as i64;
        let map = |row: &rusqlite::Row| run_row(row);
        let rows = match status.map(str::trim).filter(|s| !s.is_empty()) {
            Some(status) => {
                let mut stmt = conn
                    .prepare(&format!("{RUN_SELECT} WHERE status = ?1 ORDER BY started_at_ms DESC, run_id DESC LIMIT ?2 OFFSET ?3"))
                    .map_err(db_err)?;
                let collected = stmt
                    .query_map(params![status, limit, offset], map)
                    .map_err(db_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                collected
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{RUN_SELECT} ORDER BY started_at_ms DESC, run_id DESC LIMIT ?1 OFFSET ?2"
                    ))
                    .map_err(db_err)?;
                let collected = stmt
                    .query_map(params![limit, offset], map)
                    .map_err(db_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                collected
            }
        };
        Ok(rows)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Option<RunRow>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(
            &format!("{RUN_SELECT} WHERE run_id = ?1"),
            params![run_id],
            run_row,
        )
        .optional()
        .map_err(db_err)
    }

    /// Events of one run in order, starting after sequence number `after_seq`.
    pub fn run_events(
        &self,
        run_id: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare("SELECT seq, ts_ms, kind, node_id, payload FROM run_events WHERE run_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(
                params![
                    run_id,
                    after_seq as i64,
                    limit.clamp(1, MAX_EVENT_PAGE) as i64
                ],
                |row| {
                    let payload: String = row.get(4)?;
                    Ok(json!({
                        "seq": row.get::<_, i64>(0)?,
                        "tsMs": row.get::<_, i64>(1)?,
                        "kind": row.get::<_, String>(2)?,
                        "nodeId": row.get::<_, Option<String>>(3)?,
                        "event": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
                    }))
                },
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }
}

const RUN_SELECT: &str = "SELECT run_id, workflow_name, status, started_at_ms, finished_at_ms, summary, total_iterations, resume_attempts FROM runs";

fn run_row(row: &rusqlite::Row) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        run_id: row.get(0)?,
        workflow_name: row.get(1)?,
        status: row.get(2)?,
        started_at_ms: row.get::<_, i64>(3)? as u64,
        finished_at_ms: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        summary: row.get(5)?,
        total_iterations: row.get::<_, i64>(6)? as u32,
        resume_attempts: row.get::<_, i64>(7)? as u32,
    })
}

/// Estimated spend, in micro-USD, since `since_ms`, for one workflow or (with `None`) everything.
/// Everything an OTLP trace needs for a finished run; `None` while the run is still active or
/// unknown.
pub(crate) fn load_trace_input(
    path: &Path,
    run_id: &str,
) -> Result<Option<crate::otlp::TraceInput>, String> {
    use crate::otlp::{LlmCall, TraceInput};
    let conn = open_ro(path)?;
    let Some(run) = conn
        .query_row(
            &format!("{RUN_SELECT} WHERE run_id = ?1"),
            params![run_id],
            run_row,
        )
        .optional()
        .map_err(db_err)?
    else {
        return Ok(None);
    };
    if matches!(run.status.as_str(), "running" | "waiting_human") {
        return Ok(None);
    }
    let mut events = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT ts_ms, kind, node_id, payload FROM run_events WHERE run_id = ?1 AND kind = 'node_status' ORDER BY seq")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![run_id], |r| {
                let payload: String = r.get(3)?;
                Ok(json!({
                    "tsMs": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "nodeId": r.get::<_, Option<String>>(2)?,
                    "event": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
                }))
            })
            .map_err(db_err)?;
        for row in rows {
            events.push(row.map_err(db_err)?);
        }
    }
    let mut llm_calls = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT node_id, model, prompt_tokens, completion_tokens, cost_microusd, ts_ms FROM usage WHERE run_id = ?1 ORDER BY id")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![run_id], |r| {
                Ok(LlmCall {
                    node_id: r.get(0)?,
                    model: r.get(1)?,
                    prompt_tokens: r.get::<_, i64>(2)? as u64,
                    completion_tokens: r.get::<_, i64>(3)? as u64,
                    cost_microusd: r.get::<_, i64>(4)? as u64,
                    ts_ms: r.get::<_, i64>(5)? as u64,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            llm_calls.push(row.map_err(db_err)?);
        }
    }
    let graph: Option<String> = conn
        .query_row(
            "SELECT graph FROM run_graphs WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let nodes = graph
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|graph| graph["nodes"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|node| {
            let id = node["id"].as_str()?.to_string();
            let title = node["data"]["title"].as_str().unwrap_or(&id).to_string();
            Some((
                id,
                (
                    title,
                    node["data"]["kind"].as_str().unwrap_or("").to_string(),
                ),
            ))
        })
        .collect();
    Ok(Some(TraceInput {
        run_id: run.run_id,
        workflow: run.workflow_name,
        status: run.status,
        started_ms: run.started_at_ms,
        finished_ms: run.finished_at_ms,
        summary: run.summary,
        resume_attempts: run.resume_attempts,
        total_iterations: run.total_iterations,
        events,
        llm_calls,
        nodes,
    }))
}

fn spent_since(conn: &Connection, workflow: Option<&str>, since_ms: u64) -> i64 {
    let sql = match workflow {
        Some(_) => "SELECT COALESCE(SUM(u.cost_microusd), 0) FROM usage u JOIN runs r ON r.run_id = u.run_id WHERE u.ts_ms >= ?1 AND r.workflow_name = ?2",
        None => "SELECT COALESCE(SUM(cost_microusd), 0) FROM usage WHERE ts_ms >= ?1 AND ?2 IS NULL",
    };
    conn.query_row(sql, params![since_ms as i64, workflow], |r| r.get(0))
        .unwrap_or(0)
}

/// Start (UTC, in ms since the epoch) of the budget period that contains `now`.
fn period_start_ms(period: &str, now: u64) -> u64 {
    const DAY: u64 = 86_400_000;
    match period {
        "day" => now - now % DAY,
        "month" => {
            // Days since 1970-01-01 to civil date, then back for the first of that month.
            let z = (now / DAY) as i64 + 719_468;
            let doe = z.rem_euclid(146_097);
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let day = doy - (153 * mp + 2) / 5 + 1;
            let first_of_month = (now / DAY) as i64 - (day - 1);
            first_of_month as u64 * DAY
        }
        _ => 0,
    }
}

const TRIGGER_SELECT: &str = "SELECT id, service_id, source, idempotency_key, status, attempts, max_attempts, created_ms, next_attempt_ms, run_id, last_error, finished_ms, length(graph) FROM trigger_events";

fn trigger_row(row: &rusqlite::Row) -> rusqlite::Result<TriggerEventRow> {
    Ok(TriggerEventRow {
        id: row.get(0)?,
        service_id: row.get(1)?,
        source: row.get(2)?,
        idempotency_key: row.get(3)?,
        status: row.get(4)?,
        attempts: row.get::<_, i64>(5)? as u32,
        max_attempts: row.get::<_, i64>(6)? as u32,
        created_ms: row.get::<_, i64>(7)? as u64,
        next_attempt_ms: row.get::<_, i64>(8)? as u64,
        run_id: row.get(9)?,
        last_error: row.get(10)?,
        finished_ms: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
        payload_bytes: row.get::<_, i64>(12)? as u64,
    })
}

/// Decides what a finished run means for the event that started it: done, a retry later, or dead.
fn settle_trigger_event(conn: &Connection, run_id: &str, outcome: &str, summary: &str, now: i64) {
    let Ok(Some((id, attempts, max_attempts))) = conn
        .query_row(
            "SELECT id, attempts, max_attempts FROM trigger_events WHERE run_id = ?1 AND status = 'running'",
            params![run_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32, r.get::<_, i64>(2)? as u32)),
        )
        .optional()
    else {
        return;
    };
    let _ = match outcome {
        "completed" | "cancelled" => conn.execute(
            // The stored payload is only needed to retry, so a finished event gives its space back.
            "UPDATE trigger_events SET status = 'done', graph = '', finished_ms = ?2, last_error = CASE WHEN ?3 = 'cancelled' THEN 'The run was cancelled.' ELSE NULL END WHERE id = ?1",
            params![id, now, outcome],
        ),
        _ if attempts >= max_attempts => conn.execute(
            "UPDATE trigger_events SET status = 'dead', finished_ms = ?2, last_error = ?3 WHERE id = ?1",
            params![id, now, clip(summary)],
        ),
        _ => conn.execute(
            "UPDATE trigger_events SET status = 'queued', next_attempt_ms = ?2, last_error = ?3 WHERE id = ?1",
            params![id, now + retry_backoff_ms(attempts), clip(summary)],
        ),
    };
}

const GATE_SELECT: &str = "SELECT request_id, run_id, node_id, node_title, iteration, message, preview, channels, created_ms, deadline_ms, status, approved, feedback, channel, decided_by, decided_ms, outcome, form_schema, form_initial, form_data, four_eyes, reminded_ms, escalated_ms FROM gates";

fn clip(text: &str) -> String {
    text.chars().take(MAX_FIELD_CHARS).collect()
}

fn gate_row(row: &rusqlite::Row) -> rusqlite::Result<GateRow> {
    let channels: String = row.get(7)?;
    Ok(GateRow {
        request_id: row.get(0)?,
        run_id: row.get(1)?,
        node_id: row.get(2)?,
        node_title: row.get(3)?,
        iteration: row.get::<_, i64>(4)? as u32,
        message: row.get(5)?,
        preview: row.get(6)?,
        channels: serde_json::from_str(&channels).unwrap_or_default(),
        created_ms: row.get::<_, i64>(8)? as u64,
        deadline_ms: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        status: row.get(10)?,
        approved: row.get::<_, Option<i64>>(11)?.map(|v| v != 0),
        feedback: row.get(12)?,
        channel: row.get(13)?,
        decided_by: row.get(14)?,
        decided_ms: row.get::<_, Option<i64>>(15)?.map(|v| v as u64),
        outcome: row.get(16)?,
        form_schema: parse_json_column(row.get(17)?),
        form_initial: parse_json_column(row.get(18)?),
        form_data: parse_json_column(row.get(19)?),
        four_eyes: row.get::<_, i64>(20)? != 0,
        reminded_ms: row.get::<_, Option<i64>>(21)?.map(|v| v as u64),
        escalated_ms: row.get::<_, Option<i64>>(22)?.map(|v| v as u64),
    })
}

fn parse_json_column(raw: Option<String>) -> Option<Value> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

fn db_err(e: rusqlite::Error) -> String {
    format!("Run history error: {e}")
}

fn open_rw(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Could not open the run history at {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(db_err)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(db_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(db_err)?;
    Ok(conn)
}

fn open_ro(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Could not read the run history: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(db_err)?;
    if version > SCHEMA_VERSION {
        return Err(format!("The run history was written by a newer Loors (schema {version}); update Loors to use it."));
    }
    if version < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE runs (
                 run_id TEXT PRIMARY KEY,
                 workflow_name TEXT NOT NULL,
                 status TEXT NOT NULL,
                 started_at_ms INTEGER NOT NULL,
                 finished_at_ms INTEGER,
                 summary TEXT NOT NULL DEFAULT '',
                 total_iterations INTEGER NOT NULL DEFAULT 0,
                 owner_pid INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX runs_started ON runs(started_at_ms DESC);
             CREATE INDEX runs_status ON runs(status, started_at_ms DESC);
             CREATE TABLE run_events (
                 run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
                 seq INTEGER NOT NULL,
                 ts_ms INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 node_id TEXT,
                 payload TEXT NOT NULL,
                 PRIMARY KEY (run_id, seq)
             ) WITHOUT ROWID;
             PRAGMA user_version = 1;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 2 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE run_graphs (
                 run_id TEXT PRIMARY KEY REFERENCES runs(run_id) ON DELETE CASCADE,
                 graph_hash TEXT NOT NULL,
                 graph TEXT NOT NULL
             );
             CREATE TABLE checkpoints (
                 run_id TEXT PRIMARY KEY REFERENCES runs(run_id) ON DELETE CASCADE,
                 step INTEGER NOT NULL,
                 next_node TEXT,
                 created_ms INTEGER NOT NULL,
                 payload TEXT NOT NULL
             );
             PRAGMA user_version = 2;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 3 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE runs ADD COLUMN resume_attempts INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 3;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 4 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE gates (
                 request_id TEXT PRIMARY KEY,
                 run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
                 node_id TEXT NOT NULL,
                 node_title TEXT NOT NULL,
                 iteration INTEGER NOT NULL DEFAULT 0,
                 message TEXT NOT NULL DEFAULT '',
                 preview TEXT NOT NULL DEFAULT '',
                 channels TEXT NOT NULL DEFAULT '[]',
                 created_ms INTEGER NOT NULL,
                 deadline_ms INTEGER,
                 status TEXT NOT NULL,
                 approved INTEGER,
                 feedback TEXT,
                 channel TEXT,
                 decided_by TEXT,
                 decided_ms INTEGER,
                 outcome TEXT
             );
             CREATE INDEX gates_run ON gates(run_id, node_id);
             CREATE INDEX gates_status ON gates(status, created_ms);
             PRAGMA user_version = 4;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 5 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE trigger_events (
                 id TEXT PRIMARY KEY,
                 service_id TEXT NOT NULL,
                 source TEXT NOT NULL DEFAULT '',
                 idempotency_key TEXT,
                 status TEXT NOT NULL,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 max_attempts INTEGER NOT NULL DEFAULT 1,
                 created_ms INTEGER NOT NULL,
                 next_attempt_ms INTEGER NOT NULL,
                 owner_pid INTEGER NOT NULL DEFAULT 0,
                 run_id TEXT,
                 last_error TEXT,
                 finished_ms INTEGER,
                 graph TEXT NOT NULL
             );
             CREATE UNIQUE INDEX trigger_events_key ON trigger_events(service_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
             CREATE INDEX trigger_events_due ON trigger_events(service_id, status, next_attempt_ms);
             CREATE INDEX trigger_events_run ON trigger_events(run_id);
             PRAGMA user_version = 5;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 6 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE usage (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
                 node_id TEXT NOT NULL DEFAULT '',
                 model TEXT NOT NULL,
                 prompt_tokens INTEGER NOT NULL DEFAULT 0,
                 completion_tokens INTEGER NOT NULL DEFAULT 0,
                 cost_microusd INTEGER NOT NULL DEFAULT 0,
                 ts_ms INTEGER NOT NULL
             );
             CREATE INDEX usage_run ON usage(run_id);
             CREATE INDEX usage_ts ON usage(ts_ms);
             CREATE TABLE budgets (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 scope TEXT NOT NULL,
                 period TEXT NOT NULL,
                 limit_microusd INTEGER NOT NULL,
                 alert_pct INTEGER NOT NULL DEFAULT 80,
                 alerted_ms INTEGER NOT NULL DEFAULT 0,
                 created_ms INTEGER NOT NULL,
                 UNIQUE (scope, period)
             );
             PRAGMA user_version = 6;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 7 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE gates ADD COLUMN form_schema TEXT;
             ALTER TABLE gates ADD COLUMN form_initial TEXT;
             ALTER TABLE gates ADD COLUMN form_data TEXT;
             ALTER TABLE gates ADD COLUMN four_eyes INTEGER NOT NULL DEFAULT 0;
             CREATE TABLE run_meta (
                 run_id TEXT PRIMARY KEY,
                 started_by TEXT NOT NULL
             );
             PRAGMA user_version = 7;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 8 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE gates ADD COLUMN reminded_ms INTEGER;
             ALTER TABLE gates ADD COLUMN escalated_ms INTEGER;
             PRAGMA user_version = 8;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    if version < 9 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE gate_links (
                 nonce TEXT PRIMARY KEY,
                 request_id TEXT NOT NULL,
                 used_ms INTEGER NOT NULL
             );
             PRAGMA user_version = 9;
             COMMIT;",
        )
        .map_err(db_err)?;
    }
    Ok(())
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    let pid = sysinfo::Pid::from_u32(pid);
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), false);
    sys.process(pid).is_some()
}

/// Runs left `running` by a process that no longer exists were interrupted (crash, kill, restart).
fn mark_orphaned_runs(conn: &Connection) {
    let Ok(mut stmt) = conn
        .prepare("SELECT DISTINCT owner_pid FROM runs WHERE status IN ('running','waiting_human')")
    else {
        return;
    };
    let pids: Vec<i64> = stmt
        .query_map([], |r| r.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    for pid in pids {
        if !pid_alive(pid as u32) {
            let _ = conn.execute(
                "UPDATE runs SET status = 'interrupted', finished_at_ms = ?1, summary = CASE WHEN summary = '' THEN 'The process stopped before the run finished.' ELSE summary END
                 WHERE owner_pid = ?2 AND status IN ('running','waiting_human')",
                params![now_ms() as i64, pid],
            );
        }
    }
}

fn prune(conn: &Connection, retention_days: u64) {
    if retention_days == 0 {
        return;
    }
    let cutoff = now_ms().saturating_sub(retention_days.saturating_mul(86_400_000)) as i64;
    let _ = conn.execute(
        "DELETE FROM runs WHERE started_at_ms < ?1 AND status NOT IN ('running','waiting_human')",
        params![cutoff],
    );
    let _ = conn.execute(
        "DELETE FROM trigger_events WHERE status IN ('done','skipped','discarded','dead') AND COALESCE(finished_ms, created_ms) < ?1",
        params![cutoff],
    );
}

fn truncate_fields(value: &mut Value) {
    if let Some(map) = value.as_object_mut() {
        for field in map.values_mut() {
            if let Value::String(text) = field {
                if text.chars().count() > MAX_FIELD_CHARS {
                    let kept: String = text.chars().take(MAX_FIELD_CHARS).collect();
                    *text = format!("{kept}… [truncated]");
                }
            }
        }
    }
}

fn to_stored(ev: &EngineEvent) -> Option<StoredEvent> {
    let mut payload = serde_json::to_value(ev).ok()?;
    let kind = payload.get("type")?.as_str()?.to_string();
    // `model_state` is global to the process, not part of a run.
    let run_id = payload.get("run_id")?.as_str()?.to_string();
    let node_id = payload
        .get("node_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    truncate_fields(&mut payload);
    Some(StoredEvent {
        run_id,
        ts_ms: now_ms(),
        kind,
        node_id,
        payload,
    })
}

struct RunCounters {
    next_seq: u64,
}

fn writer_loop(
    mut conn: Connection,
    rx: Receiver<Msg>,
    pending: Arc<Mutex<HashMap<String, PendingCheckpoint>>>,
    otlp: Option<SyncSender<String>>,
) {
    let mut counters: HashMap<String, RunCounters> = HashMap::new();
    let pid = std::process::id() as i64;
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while batch.len() < BATCH_MAX {
            match rx.try_recv() {
                Ok(msg) => batch.push(msg),
                Err(_) => break,
            }
        }
        let mut barriers = Vec::new();
        let mut finished_runs: Vec<String> = Vec::new();
        if let Ok(tx) = conn.transaction() {
            for msg in batch {
                match msg {
                    Msg::Event(event) => {
                        if otlp.is_some() && event.kind == "run_finished" {
                            finished_runs.push(event.run_id.clone());
                        }
                        write_event(&tx, &mut counters, &pending, pid, event)
                    }
                    Msg::Graph { run_id, hash, json } => {
                        let _ = tx.execute(
                            "INSERT OR REPLACE INTO run_graphs (run_id, graph_hash, graph) VALUES (?1, ?2, ?3)",
                            params![run_id, hash, json],
                        );
                    }
                    Msg::Usage(u) => {
                        let _ = tx.execute(
                            "INSERT INTO usage (run_id, node_id, model, prompt_tokens, completion_tokens, cost_microusd, ts_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                            params![u.run_id, u.node_id, u.model, u.prompt_tokens as i64, u.completion_tokens as i64, u.cost_microusd as i64, u.ts_ms as i64],
                        );
                    }
                    Msg::Wake => {}
                    Msg::Barrier(done) => barriers.push(done),
                }
            }
            flush_pending(&tx, &pending, None);
            let _ = tx.commit();
        }
        if let Some(exporter) = &otlp {
            // After the commit, so the exporter reads the finished run.
            for run_id in &finished_runs {
                crate::otlp::notify_finished(exporter, run_id);
            }
        }
        for done in barriers {
            let _ = done.send(());
        }
    }
}

/// Writes the waiting checkpoints (all of them, or just `only`). A checkpoint whose run row is
/// not on disk yet stays pending and is retried on the next batch.
fn flush_pending(
    tx: &rusqlite::Transaction,
    pending: &Mutex<HashMap<String, PendingCheckpoint>>,
    only: Option<&str>,
) {
    let Ok(mut map) = pending.lock() else { return };
    let ids: Vec<String> = match only {
        Some(id) => map.keys().filter(|k| k.as_str() == id).cloned().collect(),
        None => map.keys().cloned().collect(),
    };
    for id in ids {
        let Some(cp) = map.get(&id) else { continue };
        let written = tx.execute(
            "INSERT OR REPLACE INTO checkpoints (run_id, step, next_node, created_ms, payload)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM runs WHERE run_id = ?1)",
            params![
                id,
                cp.step as i64,
                cp.next_node,
                now_ms() as i64,
                cp.payload
            ],
        );
        if matches!(written, Ok(n) if n > 0) {
            map.remove(&id);
        }
    }
}

fn write_event(
    tx: &rusqlite::Transaction,
    counters: &mut HashMap<String, RunCounters>,
    pending: &Mutex<HashMap<String, PendingCheckpoint>>,
    pid: i64,
    event: StoredEvent,
) {
    let StoredEvent {
        run_id,
        ts_ms,
        kind,
        node_id,
        payload,
    } = event;
    if kind == "run_started" {
        let name = payload
            .get("workflow_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let _ = tx.execute(
            "INSERT OR REPLACE INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, ?2, 'running', ?3, ?4)",
            params![run_id, name, ts_ms as i64, pid],
        );
    }
    // Events of runs we never saw start (e.g. history enabled mid-run) still need a parent row.
    let known = tx
        .query_row(
            "SELECT 1 FROM runs WHERE run_id = ?1",
            params![run_id],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some();
    if !known {
        let _ = tx.execute(
            "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, '', 'running', ?2, ?3)",
            params![run_id, ts_ms as i64, pid],
        );
    }
    let counter = counters
        .entry(run_id.clone())
        .or_insert_with(|| RunCounters {
            next_seq: tx
                .query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM run_events WHERE run_id = ?1",
                    params![run_id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v as u64)
                .unwrap_or(0)
                + 1,
        });
    if !(kind == "node_log" && counter.next_seq > MAX_EVENTS_PER_RUN) {
        let seq = counter.next_seq;
        counter.next_seq += 1;
        let _ = tx.execute(
            "INSERT INTO run_events (run_id, seq, ts_ms, kind, node_id, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run_id, seq as i64, ts_ms as i64, kind, node_id, payload.to_string()],
        );
    }
    match kind.as_str() {
        "run_resumed" => {
            let _ = tx.execute(
                "UPDATE runs SET status = 'running', finished_at_ms = NULL, owner_pid = ?2 WHERE run_id = ?1",
                params![run_id, pid],
            );
        }
        "human_gate_waiting" => {
            let _ = tx.execute(
                "UPDATE runs SET status = 'waiting_human' WHERE run_id = ?1 AND status = 'running'",
                params![run_id],
            );
        }
        "human_gate_resolved" => {
            let _ = tx.execute(
                "UPDATE runs SET status = 'running' WHERE run_id = ?1 AND status = 'waiting_human'",
                params![run_id],
            );
        }
        "run_finished" => {
            let outcome = payload
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("failed")
                .to_string();
            let summary = payload
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let iterations = payload
                .get("total_iterations")
                .and_then(Value::as_u64)
                .unwrap_or(0) as i64;
            let _ = tx.execute(
                "UPDATE runs SET status = ?2, finished_at_ms = ?3, summary = ?4, total_iterations = ?5 WHERE run_id = ?1",
                params![run_id, outcome, ts_ms as i64, summary, iterations],
            );
            settle_trigger_event(tx, &run_id, &outcome, &summary, ts_ms as i64);
            counters.remove(&run_id);
            // A run that did not complete keeps its last checkpoint (it is where it can be resumed
            // from); a completed one has nothing left to resume.
            flush_pending(tx, pending, Some(&run_id));
            if let Ok(mut map) = pending.lock() {
                map.remove(&run_id);
            }
            if outcome == "completed" {
                let _ = tx.execute("DELETE FROM checkpoints WHERE run_id = ?1", params![run_id]);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
