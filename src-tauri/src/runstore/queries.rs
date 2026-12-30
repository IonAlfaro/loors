//! Recording runs and checkpoints, and reading them back.

use super::maintenance::{
    mark_orphaned_runs, migrate, prune, requeue_events_of_our_pid, to_stored, writer_loop,
};
use super::schema::{
    retry_backoff_ms, GateRow, Msg, PendingCheckpoint, RunRow, RunStore, TriggerEventRow,
    DEFAULT_RETENTION_DAYS, DROPPED_EVENTS, MAX_CHECKPOINT_BYTES, MAX_EVENT_PAGE, MAX_FIELD_CHARS,
    MAX_PAGE, MAX_RESUME_ATTEMPTS, QUEUE_CAPACITY,
};
use crate::engine::types::{EngineEvent, RunCheckpoint};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
        requeue_events_of_our_pid(&conn);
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

pub(super) const RUN_SELECT: &str = "SELECT run_id, workflow_name, status, started_at_ms, finished_at_ms, summary, total_iterations, resume_attempts FROM runs";

pub(super) fn run_row(row: &rusqlite::Row) -> rusqlite::Result<RunRow> {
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

pub(super) fn spent_since(conn: &Connection, workflow: Option<&str>, since_ms: u64) -> i64 {
    let sql = match workflow {
        Some(_) => "SELECT COALESCE(SUM(u.cost_microusd), 0) FROM usage u JOIN runs r ON r.run_id = u.run_id WHERE u.ts_ms >= ?1 AND r.workflow_name = ?2",
        None => "SELECT COALESCE(SUM(cost_microusd), 0) FROM usage WHERE ts_ms >= ?1 AND ?2 IS NULL",
    };
    conn.query_row(sql, params![since_ms as i64, workflow], |r| r.get(0))
        .unwrap_or(0)
}

/// Start (UTC, in ms since the epoch) of the budget period that contains `now`.
pub(super) fn period_start_ms(period: &str, now: u64) -> u64 {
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

pub(super) const TRIGGER_SELECT: &str = "SELECT id, service_id, source, idempotency_key, status, attempts, max_attempts, created_ms, next_attempt_ms, run_id, last_error, finished_ms, length(graph) FROM trigger_events";

pub(super) fn trigger_row(row: &rusqlite::Row) -> rusqlite::Result<TriggerEventRow> {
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
pub(super) fn settle_trigger_event(
    conn: &Connection,
    run_id: &str,
    outcome: &str,
    summary: &str,
    now: i64,
) {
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

pub(super) const GATE_SELECT: &str = "SELECT request_id, run_id, node_id, node_title, iteration, message, preview, channels, created_ms, deadline_ms, status, approved, feedback, channel, decided_by, decided_ms, outcome, form_schema, form_initial, form_data, four_eyes, reminded_ms, escalated_ms FROM gates";

pub(super) fn clip(text: &str) -> String {
    text.chars().take(MAX_FIELD_CHARS).collect()
}

pub(super) fn gate_row(row: &rusqlite::Row) -> rusqlite::Result<GateRow> {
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

pub(super) fn parse_json_column(raw: Option<String>) -> Option<Value> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

pub(super) fn db_err(e: rusqlite::Error) -> String {
    format!("Run history error: {e}")
}

pub(super) fn open_rw(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Could not open the run history at {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    use_wal(&conn)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(db_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(db_err)?;
    Ok(conn)
}

/// Switching a new database to WAL fails at once when another process is doing the same: SQLite
/// does not apply the busy timeout to it.
fn use_wal(conn: &Connection) -> Result<(), String> {
    let mut attempts = 0;
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Ok(()) => return Ok(()),
            Err(err)
                if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && attempts < 100 =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(db_err(err)),
        }
    }
}

pub(super) fn open_ro(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Could not read the run history: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
    Ok(conn)
}
