//! The writer thread, schema migrations and pruning of old runs.

use super::queries::{db_err, settle_trigger_event};
use super::schema::{
    now_ms, Msg, PendingCheckpoint, StoredEvent, BATCH_MAX, DROPPED_EVENTS, MAX_EVENTS_PER_RUN,
    MAX_FIELD_CHARS, SCHEMA_VERSION,
};
use crate::engine::types::EngineEvent;
use crate::ignored::LogFailure;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn migrate(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(db_err)?;
    if version > SCHEMA_VERSION {
        return Err(format!("The run history was written by a newer Loors (schema {version}); update Loors to use it."));
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    // One process migrates at a time: the write lock is taken before looking at the version again.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)?;
    apply_migrations(&tx)?;
    tx.commit().map_err(db_err)
}

fn apply_migrations(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(db_err)?;
    if version < 1 {
        conn.execute_batch(
            "CREATE TABLE runs (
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
             PRAGMA user_version = 1;",
        )
        .map_err(db_err)?;
    }
    if version < 2 {
        conn.execute_batch(
            "CREATE TABLE run_graphs (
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
             PRAGMA user_version = 2;",
        )
        .map_err(db_err)?;
    }
    if version < 3 {
        conn.execute_batch(
            "ALTER TABLE runs ADD COLUMN resume_attempts INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 3;",
        )
        .map_err(db_err)?;
    }
    if version < 4 {
        conn.execute_batch(
            "CREATE TABLE gates (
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
             PRAGMA user_version = 4;",
        )
        .map_err(db_err)?;
    }
    if version < 5 {
        conn.execute_batch(
            "CREATE TABLE trigger_events (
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
             PRAGMA user_version = 5;",
        )
        .map_err(db_err)?;
    }
    if version < 6 {
        conn.execute_batch(
            "CREATE TABLE usage (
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
             PRAGMA user_version = 6;",
        )
        .map_err(db_err)?;
    }
    if version < 7 {
        conn.execute_batch(
            "ALTER TABLE gates ADD COLUMN form_schema TEXT;
             ALTER TABLE gates ADD COLUMN form_initial TEXT;
             ALTER TABLE gates ADD COLUMN form_data TEXT;
             ALTER TABLE gates ADD COLUMN four_eyes INTEGER NOT NULL DEFAULT 0;
             CREATE TABLE run_meta (
                 run_id TEXT PRIMARY KEY,
                 started_by TEXT NOT NULL
             );
             PRAGMA user_version = 7;",
        )
        .map_err(db_err)?;
    }
    if version < 8 {
        conn.execute_batch(
            "ALTER TABLE gates ADD COLUMN reminded_ms INTEGER;
             ALTER TABLE gates ADD COLUMN escalated_ms INTEGER;
             PRAGMA user_version = 8;",
        )
        .map_err(db_err)?;
    }
    if version < 9 {
        conn.execute_batch(
            "CREATE TABLE gate_links (
                 nonce TEXT PRIMARY KEY,
                 request_id TEXT NOT NULL,
                 used_ms INTEGER NOT NULL
             );
             PRAGMA user_version = 9;",
        )
        .map_err(db_err)?;
    }
    if version < 10 {
        conn.execute_batch(
            "CREATE TABLE miniapps (
                 id TEXT PRIMARY KEY,
                 document TEXT NOT NULL
             );
             CREATE TABLE miniapp_outputs (
                 seq INTEGER PRIMARY KEY,
                 app_id TEXT NOT NULL,
                 port TEXT NOT NULL,
                 run_id TEXT NOT NULL,
                 node_id TEXT NOT NULL,
                 step INTEGER NOT NULL,
                 value TEXT NOT NULL,
                 UNIQUE (app_id, port, run_id, node_id, step)
             );
             CREATE INDEX miniapp_output_feed ON miniapp_outputs(app_id, port, seq DESC);
             PRAGMA user_version = 10;",
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(super) fn pid_alive(pid: u32) -> bool {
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

/// Whether what `pid` was doing was left halfway, seen from a process that is just opening the
/// history. Our own number counts as gone: nothing is ours yet, so an earlier process had it (in a
/// container every process that ever served is number 1).
fn left_by_a_gone_process(pid: i64) -> bool {
    pid == i64::from(std::process::id()) || !pid_alive(pid as u32)
}

/// Events that an earlier process with our number was handing over go back to the queue.
/// `recover_trigger_events` runs when this process may already have events of its own, so it cannot
/// tell them apart.
pub(super) fn requeue_events_of_our_pid(conn: &Connection) {
    conn.execute(
        "UPDATE trigger_events SET status = 'queued', owner_pid = 0, next_attempt_ms = ?2 WHERE status = 'dispatching' AND owner_pid = ?1",
        params![i64::from(std::process::id()), now_ms() as i64],
    )
    .log_failure("runstore maintenance");
}

/// Runs left `running` by a process that no longer exists were interrupted (crash, kill, restart).
/// Only for a process that is opening the history: see [`left_by_a_gone_process`].
pub(super) fn mark_orphaned_runs(conn: &Connection) {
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
        if left_by_a_gone_process(pid) {
            conn.execute(
                "UPDATE runs SET status = 'interrupted', finished_at_ms = ?1, summary = CASE WHEN summary = '' THEN 'The process stopped before the run finished.' ELSE summary END
                 WHERE owner_pid = ?2 AND status IN ('running','waiting_human')",
                params![now_ms() as i64, pid],
            ).log_failure("runstore maintenance");
        }
    }
}

pub(super) fn prune(conn: &Connection, retention_days: u64) {
    if retention_days == 0 {
        return;
    }
    let cutoff = now_ms().saturating_sub(retention_days.saturating_mul(86_400_000)) as i64;
    conn.execute(
        "DELETE FROM runs WHERE started_at_ms < ?1 AND status NOT IN ('running','waiting_human')",
        params![cutoff],
    )
    .log_failure("runstore maintenance");
    conn.execute(
        "DELETE FROM trigger_events WHERE status IN ('done','skipped','discarded','dead') AND COALESCE(finished_ms, created_ms) < ?1",
        params![cutoff],
    ).log_failure("runstore maintenance");
}

pub(super) fn truncate_fields(value: &mut Value) {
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

pub(super) fn to_stored(ev: &EngineEvent) -> Option<StoredEvent> {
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

pub(super) struct RunCounters {
    pub(super) next_seq: u64,
}

/// Times the writer waits for the database (5 s each, the busy timeout) before giving up a batch.
const WRITE_ATTEMPTS: u32 = 6;

/// Starts the transaction of a batch, taking the write lock from the first statement. A plain
/// transaction that reads before it writes fails at once when another connection writes in
/// between, without waiting, and the batch would be lost: the end of a run, for example.
fn begin_write(conn: &Connection, batch: usize) -> Option<Transaction<'_>> {
    for attempt in 1..=WRITE_ATTEMPTS {
        match Transaction::new_unchecked(conn, TransactionBehavior::Immediate) {
            Ok(tx) => return Some(tx),
            Err(err) if attempt == WRITE_ATTEMPTS => {
                log::error!("{batch} run history entries lost: {err}");
                DROPPED_EVENTS.fetch_add(batch as u64, Ordering::Relaxed);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    None
}

pub(super) fn writer_loop(
    conn: Connection,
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
        if let Some(tx) = begin_write(&conn, batch.len()) {
            for msg in batch {
                match msg {
                    Msg::Event(event) => {
                        if otlp.is_some() && event.kind == "run_finished" {
                            finished_runs.push(event.run_id.clone());
                        }
                        write_event(&tx, &mut counters, &pending, pid, event)
                    }
                    Msg::Graph { run_id, hash, json } => {
                        tx.execute(
                            "INSERT OR REPLACE INTO run_graphs (run_id, graph_hash, graph) VALUES (?1, ?2, ?3)",
                            params![run_id, hash, json],
                        ).log_failure("runstore maintenance");
                    }
                    Msg::Usage(u) => {
                        tx.execute(
                            "INSERT INTO usage (run_id, node_id, model, prompt_tokens, completion_tokens, cost_microusd, ts_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                            params![u.run_id, u.node_id, u.model, u.prompt_tokens as i64, u.completion_tokens as i64, u.cost_microusd as i64, u.ts_ms as i64],
                        ).log_failure("runstore maintenance");
                    }
                    Msg::Wake => {}
                    Msg::Barrier(done) => barriers.push(done),
                }
            }
            flush_pending(&tx, &pending, None);
            tx.commit().log_failure("saving the run history");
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
pub(super) fn flush_pending(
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

pub(super) fn write_event(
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
        tx.execute(
            "INSERT OR REPLACE INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, ?2, 'running', ?3, ?4)",
            params![run_id, name, ts_ms as i64, pid],
        ).log_failure("runstore maintenance");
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
        tx.execute(
            "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, '', 'running', ?2, ?3)",
            params![run_id, ts_ms as i64, pid],
        ).log_failure("runstore maintenance");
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
        tx.execute(
            "INSERT INTO run_events (run_id, seq, ts_ms, kind, node_id, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run_id, seq as i64, ts_ms as i64, kind, node_id, payload.to_string()],
        ).log_failure("runstore maintenance");
    }
    match kind.as_str() {
        "run_resumed" => {
            tx.execute(
                "UPDATE runs SET status = 'running', finished_at_ms = NULL, owner_pid = ?2 WHERE run_id = ?1",
                params![run_id, pid],
            ).log_failure("runstore maintenance");
        }
        "human_gate_waiting" => {
            tx.execute(
                "UPDATE runs SET status = 'waiting_human' WHERE run_id = ?1 AND status = 'running'",
                params![run_id],
            )
            .log_failure("runstore maintenance");
        }
        "human_gate_resolved" => {
            tx.execute(
                "UPDATE runs SET status = 'running' WHERE run_id = ?1 AND status = 'waiting_human'",
                params![run_id],
            )
            .log_failure("runstore maintenance");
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
            tx.execute(
                "UPDATE runs SET status = ?2, finished_at_ms = ?3, summary = ?4, total_iterations = ?5 WHERE run_id = ?1",
                params![run_id, outcome, ts_ms as i64, summary, iterations],
            ).log_failure("runstore maintenance");
            settle_trigger_event(tx, &run_id, &outcome, &summary, ts_ms as i64);
            counters.remove(&run_id);
            // A run that did not complete keeps its last checkpoint (it is where it can be resumed
            // from); a completed one has nothing left to resume.
            flush_pending(tx, pending, Some(&run_id));
            if let Ok(mut map) = pending.lock() {
                map.remove(&run_id);
            }
            if outcome == "completed" {
                tx.execute("DELETE FROM checkpoints WHERE run_id = ?1", params![run_id])
                    .log_failure("runstore maintenance");
            }
        }
        _ => {}
    }
}
