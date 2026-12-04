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

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
#[cfg(not(test))]
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::types::{EngineEvent, RunCheckpoint};

const SCHEMA_VERSION: i64 = 4;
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
    Graph { run_id: String, hash: String, json: String },
    /// A checkpoint is waiting in the shared `pending` map.
    Wake,
    /// Replies once everything queued before it has been committed (tests, shutdown).
    Barrier(mpsc::Sender<()>),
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
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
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
            if std::env::var("LOORS_RUN_STORE").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false")) {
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
        if let Ok(result) = STORE_OVERRIDE.try_with(|store| (f.take().expect("called once"))(store)) {
            return Some(result);
        }
        return global().map(f.take().expect("not consumed by the override"));
    }
    #[cfg(not(test))]
    global().map(f)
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
pub fn gate_decide(request_id: &str, approved: bool, feedback: Option<&str>, channel: Option<&str>, decided_by: Option<&str>) {
    with_current(|store| {
        if let Err(err) = store.decide_gate(request_id, approved, feedback, channel, decided_by) {
            eprintln!("Could not store the gate decision: {err}");
        }
    });
}

/// See [`RunStore::close_gate`].
pub fn gate_close(request_id: &str, outcome: &str) {
    with_current(|store| {
        if let Err(err) = store.close_gate(request_id, outcome) {
            eprintln!("Could not close the gate: {err}");
        }
    });
}

/// Number of events dropped because the writer queue was full.
pub fn dropped_events() -> u64 {
    DROPPED_EVENTS.load(Ordering::Relaxed)
}

impl RunStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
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
        std::thread::Builder::new()
            .name("loors-run-store".into())
            .spawn(move || writer_loop(conn, rx, writer_pending))
            .map_err(|e| format!("Could not start the run history writer: {e}"))?;
        Ok(Self { tx, path: path.to_path_buf(), pending })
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
        let msg = Msg::Graph { run_id: run_id.to_string(), hash: hash.to_string(), json };
        if self.tx.try_send(msg).is_err() {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Keeps `payload` (a serialized `RunCheckpoint`) as the latest checkpoint of the run.
    /// It replaces any checkpoint of that run that has not been written yet.
    pub fn record_checkpoint(&self, run_id: &str, step: u32, next_node: Option<&str>, payload: String) {
        if payload.len() > MAX_CHECKPOINT_BYTES {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(run_id.to_string(), PendingCheckpoint { step, next_node: next_node.map(str::to_string), payload });
        }
        // If the queue is full the writer is busy and drains `pending` after its batch anyway.
        let _ = self.tx.try_send(Msg::Wake);
    }

    /// The latest stored checkpoint of a run, if it has one.
    pub fn latest_checkpoint(&self, run_id: &str) -> Result<Option<RunCheckpoint>, String> {
        let conn = open_ro(&self.path)?;
        let payload: Option<String> = conn
            .query_row("SELECT payload FROM checkpoints WHERE run_id = ?1", params![run_id], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        payload.map(|text| RunCheckpoint::from_json(&text)).transpose()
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
            .query_map(params![MAX_RESUME_ATTEMPTS as i64], |row| run_row(row))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    /// Takes ownership of an interrupted run before resuming it. Only one process can win this,
    /// so two services sharing a data directory never resume the same run twice.
    pub fn claim_for_resume(&self, run_id: &str) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "UPDATE runs SET status = 'running', finished_at_ms = NULL, summary = '', owner_pid = ?2,
                 resume_attempts = resume_attempts + 1
                 WHERE run_id = ?1 AND status = 'interrupted'",
                params![run_id, std::process::id() as i64],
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
        conn.query_row("SELECT graph_hash, graph FROM run_graphs WHERE run_id = ?1", params![run_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(db_err)
    }

    /// Registers a gate before anybody is told about it. If the same node of the same run already
    /// has a gate that was not closed (the run was interrupted and resumed), that gate is returned
    /// unchanged: same request id, same absolute deadline, and its decision if one arrived meanwhile.
    pub fn open_gate(&self, gate: &NewGate) -> Result<GateRow, String> {
        // The run row is written by the background thread; make sure it exists first.
        self.flush();
        let conn = open_rw(&self.path)?;
        if let Some(existing) = conn
            .query_row(
                &format!("{GATE_SELECT} WHERE run_id = ?1 AND node_id = ?2 AND status != 'closed' ORDER BY created_ms DESC LIMIT 1"),
                params![gate.run_id, gate.node_id],
                |row| gate_row(row),
            )
            .optional()
            .map_err(db_err)?
        {
            return Ok(existing);
        }
        let created = now_ms();
        let deadline = gate.timeout_ms.map(|t| created.saturating_add(t));
        conn.execute(
            "INSERT INTO gates (request_id, run_id, node_id, node_title, iteration, message, preview, channels, created_ms, deadline_ms, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending')",
            params![
                gate.request_id,
                gate.run_id,
                gate.node_id,
                gate.node_title,
                gate.iteration as i64,
                clip(&gate.message),
                clip(&gate.preview),
                serde_json::to_string(&gate.channels).unwrap_or_else(|_| "[]".into()),
                created as i64,
                deadline.map(|d| d as i64),
            ],
        )
        .map_err(db_err)?;
        self.get_gate(&gate.request_id)?.ok_or_else(|| "The gate was not stored.".to_string())
    }

    /// Records the answer to a pending gate. The first answer wins: `Ok(false)` means the gate
    /// was already decided or closed (or does not exist).
    pub fn decide_gate(&self, request_id: &str, approved: bool, feedback: Option<&str>, channel: Option<&str>, decided_by: Option<&str>) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "UPDATE gates SET status = 'decided', approved = ?2, feedback = ?3, channel = ?4, decided_by = ?5, decided_ms = ?6
                 WHERE request_id = ?1 AND status = 'pending'",
                params![request_id, approved as i64, feedback.map(clip), channel, decided_by, now_ms() as i64],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Marks the gate as consumed by its node (`approved`, `rejected`, `expired` or `cancelled`).
    pub fn close_gate(&self, request_id: &str, outcome: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute("UPDATE gates SET status = 'closed', outcome = ?2 WHERE request_id = ?1", params![request_id, outcome])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_gate(&self, request_id: &str) -> Result<Option<GateRow>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(&format!("{GATE_SELECT} WHERE request_id = ?1"), params![request_id], |row| gate_row(row))
            .optional()
            .map_err(db_err)
    }

    /// Gates still waiting for an answer, oldest first.
    pub fn pending_gates(&self) -> Result<Vec<GateRow>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare(&format!("{GATE_SELECT} WHERE status = 'pending' AND run_id IN (SELECT run_id FROM runs WHERE status IN ('running','waiting_human','interrupted')) ORDER BY created_ms"))
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| gate_row(row))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    /// Blocks until everything queued so far is on disk.
    pub fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        if self.tx.send(Msg::Barrier(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(10));
        }
    }

    pub fn list_runs(&self, limit: usize, offset: usize, status: Option<&str>) -> Result<Vec<RunRow>, String> {
        let conn = open_ro(&self.path)?;
        let limit = limit.clamp(1, MAX_PAGE) as i64;
        let offset = offset as i64;
        let map = |row: &rusqlite::Row| run_row(row);
        let rows = match status.map(str::trim).filter(|s| !s.is_empty()) {
            Some(status) => {
                let mut stmt = conn
                    .prepare(&format!("{RUN_SELECT} WHERE status = ?1 ORDER BY started_at_ms DESC, run_id DESC LIMIT ?2 OFFSET ?3"))
                    .map_err(db_err)?;
                let collected = stmt.query_map(params![status, limit, offset], map).map_err(db_err)?.collect::<Result<Vec<_>, _>>().map_err(db_err)?;
                collected
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!("{RUN_SELECT} ORDER BY started_at_ms DESC, run_id DESC LIMIT ?1 OFFSET ?2"))
                    .map_err(db_err)?;
                let collected = stmt.query_map(params![limit, offset], map).map_err(db_err)?.collect::<Result<Vec<_>, _>>().map_err(db_err)?;
                collected
            }
        };
        Ok(rows)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Option<RunRow>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(&format!("{RUN_SELECT} WHERE run_id = ?1"), params![run_id], |row| run_row(row))
            .optional()
            .map_err(db_err)
    }

    /// Events of one run in order, starting after sequence number `after_seq`.
    pub fn run_events(&self, run_id: &str, after_seq: u64, limit: usize) -> Result<Vec<Value>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare("SELECT seq, ts_ms, kind, node_id, payload FROM run_events WHERE run_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![run_id, after_seq as i64, limit.clamp(1, MAX_EVENT_PAGE) as i64], |row| {
                let payload: String = row.get(4)?;
                Ok(json!({
                    "seq": row.get::<_, i64>(0)?,
                    "tsMs": row.get::<_, i64>(1)?,
                    "kind": row.get::<_, String>(2)?,
                    "nodeId": row.get::<_, Option<String>>(3)?,
                    "event": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
                }))
            })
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

const GATE_SELECT: &str = "SELECT request_id, run_id, node_id, node_title, iteration, message, preview, channels, created_ms, deadline_ms, status, approved, feedback, channel, decided_by, decided_ms, outcome FROM gates";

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
    })
}

fn db_err(e: rusqlite::Error) -> String {
    format!("Run history error: {e}")
}

fn open_rw(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Could not open the run history at {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    conn.pragma_update(None, "journal_mode", "WAL").map_err(db_err)?;
    conn.pragma_update(None, "synchronous", "NORMAL").map_err(db_err)?;
    conn.pragma_update(None, "foreign_keys", "ON").map_err(db_err)?;
    Ok(conn)
}

fn open_ro(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("Could not read the run history: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db_err)?;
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
    let Ok(mut stmt) = conn.prepare("SELECT DISTINCT owner_pid FROM runs WHERE status IN ('running','waiting_human')") else { return };
    let pids: Vec<i64> = stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default();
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
    let node_id = payload.get("node_id").and_then(Value::as_str).map(str::to_string);
    truncate_fields(&mut payload);
    Some(StoredEvent { run_id, ts_ms: now_ms(), kind, node_id, payload })
}

struct RunCounters {
    next_seq: u64,
}

fn writer_loop(mut conn: Connection, rx: Receiver<Msg>, pending: Arc<Mutex<HashMap<String, PendingCheckpoint>>>) {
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
        if let Ok(tx) = conn.transaction() {
            for msg in batch {
                match msg {
                    Msg::Event(event) => write_event(&tx, &mut counters, &pending, pid, event),
                    Msg::Graph { run_id, hash, json } => {
                        let _ = tx.execute(
                            "INSERT OR REPLACE INTO run_graphs (run_id, graph_hash, graph) VALUES (?1, ?2, ?3)",
                            params![run_id, hash, json],
                        );
                    }
                    Msg::Wake => {}
                    Msg::Barrier(done) => barriers.push(done),
                }
            }
            flush_pending(&tx, &pending, None);
            let _ = tx.commit();
        }
        for done in barriers {
            let _ = done.send(());
        }
    }
}

/// Writes the waiting checkpoints (all of them, or just `only`). A checkpoint whose run row is
/// not on disk yet stays pending and is retried on the next batch.
fn flush_pending(tx: &rusqlite::Transaction, pending: &Mutex<HashMap<String, PendingCheckpoint>>, only: Option<&str>) {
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
            params![id, cp.step as i64, cp.next_node, now_ms() as i64, cp.payload],
        );
        if matches!(written, Ok(n) if n > 0) {
            map.remove(&id);
        }
    }
}

fn write_event(tx: &rusqlite::Transaction, counters: &mut HashMap<String, RunCounters>, pending: &Mutex<HashMap<String, PendingCheckpoint>>, pid: i64, event: StoredEvent) {
    let StoredEvent { run_id, ts_ms, kind, node_id, payload } = event;
    if kind == "run_started" {
        let name = payload.get("workflow_name").and_then(Value::as_str).unwrap_or("").to_string();
        let _ = tx.execute(
            "INSERT OR REPLACE INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, ?2, 'running', ?3, ?4)",
            params![run_id, name, ts_ms as i64, pid],
        );
    }
    // Events of runs we never saw start (e.g. history enabled mid-run) still need a parent row.
    let known = tx
        .query_row("SELECT 1 FROM runs WHERE run_id = ?1", params![run_id], |_| Ok(()))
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
    let counter = counters.entry(run_id.clone()).or_insert_with(|| RunCounters {
        next_seq: tx
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM run_events WHERE run_id = ?1", params![run_id], |r| r.get::<_, i64>(0))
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
            let _ = tx.execute("UPDATE runs SET status = 'waiting_human' WHERE run_id = ?1 AND status = 'running'", params![run_id]);
        }
        "human_gate_resolved" => {
            let _ = tx.execute("UPDATE runs SET status = 'running' WHERE run_id = ?1 AND status = 'waiting_human'", params![run_id]);
        }
        "run_finished" => {
            let outcome = payload.get("outcome").and_then(Value::as_str).unwrap_or("failed").to_string();
            let summary = payload.get("summary").and_then(Value::as_str).unwrap_or("").to_string();
            let iterations = payload.get("total_iterations").and_then(Value::as_u64).unwrap_or(0) as i64;
            let _ = tx.execute(
                "UPDATE runs SET status = ?2, finished_at_ms = ?3, summary = ?4, total_iterations = ?5 WHERE run_id = ?1",
                params![run_id, outcome, ts_ms as i64, summary, iterations],
            );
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
mod tests {
    use super::*;
    use crate::engine::types::{LogStreamKind, NodeStatusKind, RunOutcomeKind};

    fn store() -> (tempfile::TempDir, RunStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = RunStore::open(&dir.path().join("loors.db")).unwrap();
        (dir, store)
    }

    fn started(id: &str) -> EngineEvent {
        EngineEvent::RunStarted { run_id: id.into(), workflow_name: "Invoices".into() }
    }

    fn finished(id: &str, outcome: RunOutcomeKind) -> EngineEvent {
        EngineEvent::RunFinished { run_id: id.into(), outcome, total_iterations: 3, summary: "done".into() }
    }

    #[test]
    fn records_a_run_from_start_to_finish() {
        let (_dir, store) = store();
        store.record(&started("run-1"));
        store.record(&EngineEvent::NodeStatus {
            run_id: "run-1".into(), node_id: "n1".into(), status: NodeStatusKind::Running, iteration: 1, message: None,
        });
        store.record(&finished("run-1", RunOutcomeKind::Completed));
        store.flush();

        let run = store.get_run("run-1").unwrap().unwrap();
        assert_eq!(run.workflow_name, "Invoices");
        assert_eq!(run.status, "completed");
        assert_eq!(run.total_iterations, 3);
        assert!(run.finished_at_ms.is_some());

        let events = store.run_events("run-1", 0, 100).unwrap();
        let kinds: Vec<_> = events.iter().map(|e| e["kind"].as_str().unwrap().to_string()).collect();
        assert_eq!(kinds, ["run_started", "node_status", "run_finished"]);
        assert_eq!(events[1]["nodeId"], "n1");
        assert_eq!(events[2]["seq"], 3);
        assert_eq!(store.run_events("run-1", 2, 100).unwrap().len(), 1);
    }

    #[test]
    fn gate_waiting_changes_status_and_resolution_restores_it() {
        let (_dir, store) = store();
        store.record(&started("run-g"));
        store.record(&EngineEvent::HumanGateWaiting {
            request_id: "req".into(), run_id: "run-g".into(), node_id: "gate".into(), node_title: "Review".into(),
            iteration: 1, message: "ok?".into(), git_diff: String::new(), external_channels: vec![],
        });
        store.flush();
        assert_eq!(store.get_run("run-g").unwrap().unwrap().status, "waiting_human");
        store.record(&EngineEvent::HumanGateResolved { request_id: "req".into(), run_id: "run-g".into() });
        store.flush();
        assert_eq!(store.get_run("run-g").unwrap().unwrap().status, "running");
    }

    #[test]
    fn lists_newest_first_filters_by_status_and_pages() {
        let (_dir, store) = store();
        for (i, outcome) in [RunOutcomeKind::Completed, RunOutcomeKind::Failed, RunOutcomeKind::Completed].into_iter().enumerate() {
            let id = format!("run-{i}");
            store.record(&started(&id));
            store.record(&finished(&id, outcome));
            store.flush();
            std::thread::sleep(Duration::from_millis(3));
        }
        let all = store.list_runs(10, 0, None).unwrap();
        assert_eq!(all.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), ["run-2", "run-1", "run-0"]);
        let failed = store.list_runs(10, 0, Some("failed")).unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].run_id, "run-1");
        assert_eq!(store.list_runs(1, 1, None).unwrap()[0].run_id, "run-1");
    }

    #[test]
    fn long_fields_are_truncated_and_events_without_a_run_are_ignored() {
        let (_dir, store) = store();
        store.record(&started("run-t"));
        store.record(&EngineEvent::NodeLog {
            run_id: "run-t".into(), node_id: "n".into(), node_title: "N".into(), iteration: 1,
            stream: LogStreamKind::Stdout, text: "x".repeat(MAX_FIELD_CHARS * 2),
        });
        store.record(&EngineEvent::ModelState { loaded: true, model_name: None, context_size: None });
        store.flush();
        let events = store.run_events("run-t", 0, 10).unwrap();
        assert_eq!(events.len(), 2);
        let text = events[1]["event"]["text"].as_str().unwrap();
        assert!(text.ends_with("[truncated]") && text.chars().count() < MAX_FIELD_CHARS + 20);
    }

    #[test]
    fn runs_of_a_dead_process_are_marked_interrupted_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loors.db");
        {
            let conn = open_rw(&path).unwrap();
            migrate(&conn).unwrap();
            // A pid that cannot belong to a live process.
            conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES ('ghost', 'W', 'running', ?1, 4294967290)",
                params![now_ms() as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES ('mine', 'W', 'running', ?1, ?2)",
                params![now_ms() as i64, std::process::id() as i64],
            )
            .unwrap();
        }
        let store = RunStore::open(&path).unwrap();
        let ghost = store.get_run("ghost").unwrap().unwrap();
        assert_eq!(ghost.status, "interrupted");
        assert!(ghost.finished_at_ms.is_some());
        assert_eq!(store.get_run("mine").unwrap().unwrap().status, "running");
    }

    #[test]
    fn old_finished_runs_are_pruned_but_active_ones_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loors.db");
        let conn = open_rw(&path).unwrap();
        migrate(&conn).unwrap();
        for (id, status) in [("old-done", "completed"), ("old-active", "running")] {
            conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms) VALUES (?1, 'W', ?2, 1000)",
                params![id, status],
            )
            .unwrap();
            conn.execute("INSERT INTO run_events (run_id, seq, ts_ms, kind, payload) VALUES (?1, 1, 1000, 'run_started', '{}')", params![id]).unwrap();
        }
        prune(&conn, 30);
        let ids: Vec<String> = conn.prepare("SELECT run_id FROM runs").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
        assert_eq!(ids, ["old-active"]);
        let events: i64 = conn.query_row("SELECT COUNT(*) FROM run_events", [], |r| r.get(0)).unwrap();
        assert_eq!(events, 1, "events of pruned runs go with them");
    }

    fn checkpoint_json(run_id: &str, step: u32, next: &str) -> String {
        RunCheckpoint {
            schema_version: crate::engine::types::CHECKPOINT_SCHEMA_VERSION,
            run_id: run_id.into(),
            graph_hash: "h".into(),
            next_node: Some(next.into()),
            steps: step,
            elapsed_ms: 10,
            llm_budget_remaining: None,
            ctx: Default::default(),
        }
        .to_json()
        .unwrap()
    }

    #[test]
    fn a_failed_run_keeps_its_latest_checkpoint_and_a_completed_one_drops_it() {
        let (_dir, store) = store();
        for (id, outcome) in [("bad", RunOutcomeKind::Failed), ("good", RunOutcomeKind::Completed)] {
            store.record(&started(id));
            store.record_graph(id, "hash", "{\"nodes\":[]}".into());
            store.record_checkpoint(id, 1, Some("a"), checkpoint_json(id, 1, "a"));
            store.record_checkpoint(id, 2, Some("b"), checkpoint_json(id, 2, "b"));
            store.record(&finished(id, outcome));
        }
        store.flush();
        let kept = store.latest_checkpoint("bad").unwrap().unwrap();
        assert_eq!((kept.steps, kept.next_node.as_deref()), (2, Some("b")), "resume from the node that failed");
        assert!(store.latest_checkpoint("good").unwrap().is_none());
        assert_eq!(store.run_graph("bad").unwrap().unwrap().0, "hash");
    }

    #[test]
    fn a_newer_checkpoint_replaces_the_previous_one() {
        let (_dir, store) = store();
        store.record(&started("run-c"));
        store.flush();
        store.record_checkpoint("run-c", 1, Some("a"), checkpoint_json("run-c", 1, "a"));
        store.flush();
        assert_eq!(store.latest_checkpoint("run-c").unwrap().unwrap().steps, 1);
        store.record_checkpoint("run-c", 5, Some("e"), checkpoint_json("run-c", 5, "e"));
        store.flush();
        let cp = store.latest_checkpoint("run-c").unwrap().unwrap();
        assert_eq!((cp.steps, cp.next_node.as_deref()), (5, Some("e")));
    }

    #[test]
    fn a_checkpoint_that_arrives_before_its_run_row_is_written_later() {
        let (_dir, store) = store();
        // The pending map is filled directly, as when the writer lags behind the engine.
        store.pending.lock().unwrap().insert(
            "late".into(),
            PendingCheckpoint { step: 3, next_node: Some("n".into()), payload: checkpoint_json("late", 3, "n") },
        );
        store.flush();
        assert!(store.latest_checkpoint("late").unwrap().is_none());
        store.record(&started("late"));
        store.flush();
        assert_eq!(store.latest_checkpoint("late").unwrap().unwrap().steps, 3);
    }

    #[test]
    fn oversized_checkpoints_are_skipped_without_failing() {
        let (_dir, store) = store();
        store.record(&started("run-big"));
        store.record_checkpoint("run-big", 1, None, "x".repeat(MAX_CHECKPOINT_BYTES + 1));
        store.flush();
        assert!(store.latest_checkpoint("run-big").unwrap().is_none());
    }

    #[test]
    fn a_v1_database_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loors.db");
        {
            let conn = open_rw(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE runs (run_id TEXT PRIMARY KEY, workflow_name TEXT NOT NULL, status TEXT NOT NULL, started_at_ms INTEGER NOT NULL, finished_at_ms INTEGER, summary TEXT NOT NULL DEFAULT '', total_iterations INTEGER NOT NULL DEFAULT 0, owner_pid INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE run_events (run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE, seq INTEGER NOT NULL, ts_ms INTEGER NOT NULL, kind TEXT NOT NULL, node_id TEXT, payload TEXT NOT NULL, PRIMARY KEY (run_id, seq)) WITHOUT ROWID;
                 INSERT INTO runs (run_id, workflow_name, status, started_at_ms, finished_at_ms) VALUES ('old', 'W', 'completed', strftime('%s','now') * 1000, strftime('%s','now') * 1000);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let store = RunStore::open(&path).unwrap();
        assert_eq!(store.get_run("old").unwrap().unwrap().status, "completed");
        store.record(&started("new"));
        store.record_checkpoint("new", 1, None, checkpoint_json("new", 1, "a"));
        store.flush();
        assert!(store.latest_checkpoint("new").unwrap().is_some());
    }

    fn gate(run_id: &str, node: &str, request_id: &str, timeout_ms: Option<u64>) -> NewGate {
        NewGate {
            request_id: request_id.into(),
            run_id: run_id.into(),
            node_id: node.into(),
            node_title: "Review".into(),
            iteration: 2,
            message: "Approve?".into(),
            preview: "diff".into(),
            channels: vec!["email".into()],
            timeout_ms,
        }
    }

    #[test]
    fn a_gate_is_stored_answered_once_and_closed() {
        let (_dir, store) = store();
        store.record(&started("r1"));
        let opened = store.open_gate(&gate("r1", "n1", "g1", Some(60_000))).unwrap();
        assert_eq!((opened.status.as_str(), opened.iteration, opened.channels.clone()), ("pending", 2, vec!["email".to_string()]));
        assert_eq!(opened.deadline_ms, Some(opened.created_ms + 60_000));
        assert_eq!(store.pending_gates().unwrap().len(), 1);

        assert!(store.decide_gate("g1", true, Some("ok"), Some("api"), Some("ana")).unwrap());
        assert!(!store.decide_gate("g1", false, None, None, None).unwrap(), "the first answer wins");
        let decided = store.get_gate("g1").unwrap().unwrap();
        assert_eq!((decided.status.as_str(), decided.approved, decided.decided_by.as_deref()), ("decided", Some(true), Some("ana")));
        assert!(store.pending_gates().unwrap().is_empty());

        store.close_gate("g1", "approved").unwrap();
        let closed = store.get_gate("g1").unwrap().unwrap();
        assert_eq!((closed.status.as_str(), closed.outcome.as_deref()), ("closed", Some("approved")));
    }

    #[test]
    fn reopening_a_gate_returns_the_stored_one_until_it_is_closed() {
        let (_dir, store) = store();
        store.record(&started("r1"));
        let first = store.open_gate(&gate("r1", "n1", "g1", Some(60_000))).unwrap();
        let again = store.open_gate(&gate("r1", "n1", "g-other", Some(999_000))).unwrap();
        assert_eq!((again.request_id.as_str(), again.deadline_ms), ("g1", first.deadline_ms));
        // Another node, or another run, has its own gate.
        assert_eq!(store.open_gate(&gate("r1", "n2", "g2", None)).unwrap().request_id, "g2");
        store.close_gate("g1", "approved").unwrap();
        // Once consumed, the same node (a later loop iteration) gets a new gate.
        assert_eq!(store.open_gate(&gate("r1", "n1", "g3", None)).unwrap().request_id, "g3");
    }

    #[test]
    fn gates_of_finished_runs_are_not_listed_as_pending() {
        let (_dir, store) = store();
        store.record(&started("r1"));
        store.open_gate(&gate("r1", "n1", "g1", None)).unwrap();
        assert_eq!(store.pending_gates().unwrap().len(), 1);
        store.record(&finished("r1", RunOutcomeKind::Cancelled));
        store.flush();
        assert!(store.pending_gates().unwrap().is_empty());
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loors.db");
        let conn = open_rw(&path).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
        drop(conn);
        assert!(RunStore::open(&path).unwrap_err().contains("newer Loors"));
    }
}
