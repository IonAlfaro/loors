//! The durable queue of trigger events: waiting, running, retried or given up.

use super::maintenance::pid_alive;
use super::queries::{
    clip, db_err, open_ro, open_rw, settle_trigger_event, trigger_row, TRIGGER_SELECT,
};
use super::schema::{
    now_ms, ClaimedEvent, EnqueuedEvent, RunStore, TriggerEventRow, MAX_PAGE,
    MAX_TRIGGER_EVENT_BYTES,
};
use rusqlite::{params, OptionalExtension};

impl RunStore {
    /// Stores an incoming trigger event before it is dispatched. With an idempotency key, a second
    /// event with the same key for the same service is reported as a duplicate and not stored.
    pub fn enqueue_trigger_event(
        &self,
        service_id: &str,
        source: &str,
        key: Option<&str>,
        graph_json: &str,
        max_attempts: u32,
    ) -> Result<EnqueuedEvent, String> {
        if graph_json.len() > MAX_TRIGGER_EVENT_BYTES {
            return Err("The event is too large to be stored.".into());
        }
        let conn = open_rw(&self.path)?;
        let key = key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(|k| k.chars().take(200).collect::<String>());
        let id: String = crate::random_token::generate_random_token()
            .chars()
            .take(24)
            .collect();
        let now = now_ms() as i64;
        // The unique index decides, not a look beforehand: two events with one key may arrive at once.
        let stored = conn.execute(
            "INSERT INTO trigger_events (id, service_id, source, idempotency_key, status, attempts, max_attempts, created_ms, next_attempt_ms, owner_pid, graph)
             VALUES (?1, ?2, ?3, ?4, 'dispatching', 0, ?5, ?6, ?6, ?7, ?8)
             ON CONFLICT (service_id, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING",
            params![id, service_id, source, key, max_attempts.max(1) as i64, now, std::process::id() as i64, graph_json],
        )
        .map_err(db_err)?;
        if stored == 0 {
            let id = conn
                .query_row(
                    "SELECT id FROM trigger_events WHERE service_id = ?1 AND idempotency_key = ?2",
                    params![service_id, key],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            return Ok(EnqueuedEvent {
                id,
                duplicate: true,
            });
        }
        Ok(EnqueuedEvent {
            id,
            duplicate: false,
        })
    }

    /// The engine accepted the event: it is now a run. If that run already finished, settle it.
    pub fn trigger_event_started(&self, id: &str, run_id: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute("UPDATE trigger_events SET status = 'running', run_id = ?2, attempts = attempts + 1, owner_pid = 0 WHERE id = ?1", params![id, run_id])
            .map_err(db_err)?;
        let finished: Option<(String, String)> = conn
            .query_row(
                "SELECT status, summary FROM runs WHERE run_id = ?1 AND status IN ('completed','failed','exhausted','cancelled')",
                params![run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((outcome, summary)) = finished {
            settle_trigger_event(&conn, run_id, &outcome, &summary, now_ms() as i64);
        }
        Ok(())
    }

    /// Puts an event back in the queue (service busy or stopping), without using up an attempt.
    pub fn trigger_event_requeue(
        &self,
        id: &str,
        delay_ms: u64,
        reason: &str,
    ) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute(
            "UPDATE trigger_events SET status = 'queued', owner_pid = 0, next_attempt_ms = ?2, last_error = ?3 WHERE id = ?1 AND status IN ('dispatching','queued')",
            params![id, (now_ms() + delay_ms) as i64, clip(reason)],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// The service was busy and its policy drops events: keep the record, but do not retry it. Its
    /// key is let go, so the sender, who was told it did not run, may send it again.
    pub fn trigger_event_skipped(&self, id: &str, reason: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute(
            "UPDATE trigger_events SET status = 'skipped', owner_pid = 0, idempotency_key = NULL, last_error = ?2, finished_ms = ?3 WHERE id = ?1 AND status = 'dispatching'",
            params![id, clip(reason), now_ms() as i64],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Takes the events of `service_id` that are due, marking them `dispatching` so no other
    /// dispatcher takes them too.
    pub fn claim_due_trigger_events(
        &self,
        service_id: &str,
        limit: usize,
    ) -> Result<Vec<ClaimedEvent>, String> {
        let conn = open_rw(&self.path)?;
        let ids: Vec<(String, String)> = {
            let mut stmt = conn
                .prepare("SELECT id, graph FROM trigger_events WHERE service_id = ?1 AND status = 'queued' AND next_attempt_ms <= ?2 ORDER BY created_ms LIMIT ?3")
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![service_id, now_ms() as i64, limit as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows
        };
        let mut claimed = Vec::new();
        for (id, graph_json) in ids {
            let changed = conn
                .execute("UPDATE trigger_events SET status = 'dispatching', owner_pid = ?2 WHERE id = ?1 AND status = 'queued'", params![id, std::process::id() as i64])
                .map_err(db_err)?;
            if changed == 1 {
                claimed.push(ClaimedEvent { id, graph_json });
            }
        }
        Ok(claimed)
    }

    /// Startup housekeeping, after interrupted runs were resumed: events that were being handed to
    /// the engine by a process that no longer exists go back to the queue (their run never
    /// started), and events whose run was interrupted and not resumed go to the dead-letter queue
    /// (part of the work may have happened, so a person decides). Returns how many of each.
    pub fn recover_trigger_events(&self) -> Result<(usize, usize), String> {
        let conn = open_rw(&self.path)?;
        let pids: Vec<i64> = {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT owner_pid FROM trigger_events WHERE status = 'dispatching'",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| r.get(0))
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows
        };
        let mut requeued = 0;
        for pid in pids {
            if !pid_alive(pid as u32) {
                requeued += conn
                    .execute("UPDATE trigger_events SET status = 'queued', owner_pid = 0, next_attempt_ms = ?2 WHERE status = 'dispatching' AND owner_pid = ?1", params![pid, now_ms() as i64])
                    .map_err(db_err)?;
            }
        }
        let dead = conn
            .execute(
                "UPDATE trigger_events SET status = 'dead', finished_ms = ?1, last_error = 'The run was interrupted and could not be resumed automatically.'
                 WHERE status = 'running' AND run_id IN (SELECT run_id FROM runs WHERE status = 'interrupted')",
                params![now_ms() as i64],
            )
            .map_err(db_err)?;
        Ok((requeued, dead))
    }

    /// An event that can never be dispatched (for example its stored graph is unreadable).
    pub fn trigger_event_dead(&self, id: &str, reason: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute("UPDATE trigger_events SET status = 'dead', owner_pid = 0, last_error = ?2, finished_ms = ?3 WHERE id = ?1", params![id, clip(reason), now_ms() as i64])
            .map_err(db_err)?;
        Ok(())
    }

    /// Sends a dead or skipped event back to the queue for a fresh set of attempts.
    pub fn retry_trigger_event(&self, id: &str) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "UPDATE trigger_events SET status = 'queued', attempts = 0, owner_pid = 0, next_attempt_ms = ?2, finished_ms = NULL
                 WHERE id = ?1 AND status IN ('dead','skipped')",
                params![id, now_ms() as i64],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Gives up on a dead event. The record stays for the audit trail.
    pub fn discard_trigger_event(&self, id: &str) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute("UPDATE trigger_events SET status = 'discarded', finished_ms = ?2 WHERE id = ?1 AND status IN ('dead','skipped','queued')", params![id, now_ms() as i64])
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    pub fn list_trigger_events(
        &self,
        service_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<TriggerEventRow>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare(&format!(
                "{TRIGGER_SELECT} WHERE (?1 IS NULL OR service_id = ?1) AND (?2 IS NULL OR status = ?2) ORDER BY created_ms DESC, id LIMIT ?3 OFFSET ?4"
            ))
            .map_err(db_err)?;
        let norm = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let rows = stmt
            .query_map(
                params![
                    norm(service_id),
                    norm(status),
                    limit.clamp(1, MAX_PAGE) as i64,
                    offset as i64
                ],
                trigger_row,
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    /// Number of trigger events per status (for metrics).
    pub fn trigger_event_counts(&self) -> Result<Vec<(String, u64)>, String> {
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare("SELECT status, COUNT(*) FROM trigger_events GROUP BY status ORDER BY status")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    #[cfg(test)]
    pub fn get_trigger_event(&self, id: &str) -> Result<Option<TriggerEventRow>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(
            &format!("{TRIGGER_SELECT} WHERE id = ?1"),
            params![id],
            trigger_row,
        )
        .optional()
        .map_err(db_err)
    }
}
