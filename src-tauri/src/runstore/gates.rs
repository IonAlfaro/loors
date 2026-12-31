//! Human gates in the run history: who decided what, and single-use links.

use super::queries::{clip, db_err, gate_row, open_ro, open_rw, GATE_SELECT};
use super::schema::{now_ms, GateRow, NewGate, RunStore};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

impl RunStore {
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
                gate_row,
            )
            .optional()
            .map_err(db_err)?
        {
            return Ok(existing);
        }
        let created = now_ms();
        let deadline = gate
            .deadline_ms
            .or_else(|| gate.timeout_ms.map(|t| created.saturating_add(t)));
        conn.execute(
            "INSERT INTO gates (request_id, run_id, node_id, node_title, iteration, message, preview, channels, created_ms, deadline_ms, status, form_schema, form_initial, four_eyes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', ?11, ?12, ?13)",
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
                gate.form_schema.as_ref().map(Value::to_string),
                gate.form_initial.as_ref().map(Value::to_string),
                gate.four_eyes as i64,
            ],
        )
        .map_err(db_err)?;
        self.get_gate(&gate.request_id)?
            .ok_or_else(|| "The gate was not stored.".to_string())
    }

    /// Records the answer to a pending gate. The first answer wins: `Ok(false)` means the gate
    /// was already decided or closed (or does not exist).
    #[cfg(test)]
    pub fn decide_gate(
        &self,
        request_id: &str,
        approved: bool,
        feedback: Option<&str>,
        channel: Option<&str>,
        decided_by: Option<&str>,
    ) -> Result<bool, String> {
        self.decide_gate_with_data(request_id, approved, feedback, channel, decided_by, None)
    }

    /// Records the first answer to a pending gate together with its submitted form data.
    pub fn decide_gate_with_data(
        &self,
        request_id: &str,
        approved: bool,
        feedback: Option<&str>,
        channel: Option<&str>,
        decided_by: Option<&str>,
        data: Option<&Value>,
    ) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "UPDATE gates SET status = 'decided', approved = ?2, feedback = ?3, channel = ?4, decided_by = ?5, decided_ms = ?6, form_data = ?7
                 WHERE request_id = ?1 AND status = 'pending'",
                params![request_id, approved as i64, feedback.map(clip), channel, decided_by, now_ms() as i64, data.map(Value::to_string)],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Records that the SLA `stage` (`reminder` or `escalated`) went out. `Ok(true)` only for the
    /// caller that set it, so two processes sharing the history do not both notify. An escalation
    /// also counts as the reminder.
    pub fn mark_gate_sla(&self, request_id: &str, stage: &str) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let now = now_ms() as i64;
        let changed = match stage {
            "reminder" => conn.execute("UPDATE gates SET reminded_ms = ?2 WHERE request_id = ?1 AND reminded_ms IS NULL AND status = 'pending'", params![request_id, now]),
            "escalated" => conn.execute("UPDATE gates SET escalated_ms = ?2, reminded_ms = COALESCE(reminded_ms, ?2) WHERE request_id = ?1 AND escalated_ms IS NULL AND status = 'pending'", params![request_id, now]),
            _ => return Err("Unknown SLA stage".into()),
        }
        .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Lets an approval link through once: `Ok(true)` for the first use of `nonce`, `Ok(false)` after.
    pub fn consume_gate_link(&self, nonce: &str, request_id: &str) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO gate_links (nonce, request_id, used_ms) VALUES (?1, ?2, ?3)",
                params![nonce, request_id, now_ms() as i64],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// Remembers who started a run (a token id, `studio:<user>`, `trigger:<service>`...), for the
    /// four-eyes rule of gates.
    pub fn set_run_starter(&self, run_id: &str, started_by: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute(
            "INSERT INTO run_meta (run_id, started_by) VALUES (?1, ?2) ON CONFLICT(run_id) DO NOTHING",
            params![run_id, started_by.chars().take(200).collect::<String>()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn run_starter(&self, run_id: &str) -> Result<Option<String>, String> {
        let conn = open_rw(&self.path)?;
        conn.query_row(
            "SELECT started_by FROM run_meta WHERE run_id = ?1",
            params![run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)
    }

    /// Marks the gate as consumed by its node (`approved`, `rejected`, `expired` or `cancelled`).
    pub fn close_gate(&self, request_id: &str, outcome: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        conn.execute(
            "UPDATE gates SET status = 'closed', outcome = ?2 WHERE request_id = ?1",
            params![request_id, outcome],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn get_gate(&self, request_id: &str) -> Result<Option<GateRow>, String> {
        let conn = open_ro(&self.path)?;
        conn.query_row(
            &format!("{GATE_SELECT} WHERE request_id = ?1"),
            params![request_id],
            gate_row,
        )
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
            .query_map([], gate_row)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }
}
