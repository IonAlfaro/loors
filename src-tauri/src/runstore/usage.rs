//! Tokens and cost of each run, and the budgets that limit them.

use super::queries::{db_err, open_ro, open_rw, period_start_ms, spent_since};
use super::schema::{now_ms, BudgetRow, Msg, RunStore, UsageRecord, DROPPED_EVENTS};
use crate::ignored::LogFailure;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

impl RunStore {
    pub fn record_usage(&self, usage: UsageRecord) {
        if self.tx.try_send(Msg::Usage(usage)).is_err() {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Creates or replaces the budget for `(scope, period)`.
    pub fn set_budget(
        &self,
        scope: &str,
        period: &str,
        limit_microusd: u64,
        alert_pct: u32,
    ) -> Result<i64, String> {
        let scope = scope.trim();
        if scope != "global"
            && !scope
                .strip_prefix("workflow:")
                .is_some_and(|name| !name.trim().is_empty())
        {
            return Err("scope must be 'global' or 'workflow:<name>'".into());
        }
        if !matches!(period, "day" | "month" | "total") {
            return Err("period must be 'day', 'month' or 'total'".into());
        }
        if limit_microusd == 0 {
            return Err("the limit must be greater than 0".into());
        }
        let conn = open_rw(&self.path)?;
        conn.execute(
            "INSERT INTO budgets (scope, period, limit_microusd, alert_pct, alerted_ms, created_ms) VALUES (?1, ?2, ?3, ?4, 0, ?5)
             ON CONFLICT(scope, period) DO UPDATE SET limit_microusd = excluded.limit_microusd, alert_pct = excluded.alert_pct, alerted_ms = 0",
            params![scope, period, limit_microusd as i64, alert_pct.clamp(1, 100) as i64, now_ms() as i64],
        )
        .map_err(db_err)?;
        conn.query_row(
            "SELECT id FROM budgets WHERE scope = ?1 AND period = ?2",
            params![scope, period],
            |r| r.get(0),
        )
        .map_err(db_err)
    }

    pub fn delete_budget(&self, id: i64) -> Result<bool, String> {
        let conn = open_rw(&self.path)?;
        Ok(conn
            .execute("DELETE FROM budgets WHERE id = ?1", params![id])
            .map_err(db_err)?
            == 1)
    }

    pub fn list_budgets(&self) -> Result<Vec<BudgetRow>, String> {
        self.flush();
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare("SELECT id, scope, period, limit_microusd, alert_pct FROM budgets ORDER BY scope, period")
            .map_err(db_err)?;
        let base: Vec<(i64, String, String, i64, i64)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let now = now_ms();
        Ok(base
            .into_iter()
            .map(|(id, scope, period, limit, alert_pct)| {
                let start = period_start_ms(&period, now);
                let spent = spent_since(&conn, scope.strip_prefix("workflow:"), start);
                BudgetRow {
                    id,
                    scope,
                    period,
                    limit_microusd: limit as u64,
                    alert_pct: alert_pct as u32,
                    spent_microusd: spent as u64,
                    period_start_ms: start,
                    alerting: spent.saturating_mul(100) >= limit.saturating_mul(alert_pct),
                    exceeded: spent >= limit,
                }
            })
            .collect())
    }

    /// Refuses a new model call when a budget that covers `run_id` (the global one, or the one of
    /// its workflow) is used up. Spending is measured from the usage table, so concurrent runs
    /// share the budget; calls already in flight can still overshoot it a little.
    pub fn check_budgets(&self, run_id: &str) -> Result<(), String> {
        let conn = open_rw(&self.path)?;
        let workflow: Option<String> = conn
            .query_row(
                "SELECT workflow_name FROM runs WHERE run_id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let workflow_scope = workflow.as_deref().map(|name| format!("workflow:{name}"));
        let mut stmt = conn
            .prepare("SELECT id, scope, period, limit_microusd, alert_pct, alerted_ms FROM budgets WHERE scope = 'global' OR scope = ?1")
            .map_err(db_err)?;
        let rows: Vec<(i64, String, String, i64, i64, i64)> = stmt
            .query_map(params![workflow_scope.unwrap_or_default()], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        drop(stmt);
        let now = now_ms();
        for (id, scope, period, limit, alert_pct, alerted_ms) in rows {
            let start = period_start_ms(&period, now);
            let spent = spent_since(&conn, scope.strip_prefix("workflow:"), start);
            if spent >= limit {
                return Err(format!(
                    "Budget reached ({scope}, {period}): ${:.2} of ${:.2} estimated spend.",
                    spent as f64 / 1e6,
                    limit as f64 / 1e6
                ));
            }
            if spent.saturating_mul(100) >= limit.saturating_mul(alert_pct)
                && (alerted_ms as u64) < start.max(1)
            {
                conn.execute(
                    "UPDATE budgets SET alerted_ms = ?2 WHERE id = ?1",
                    params![id, now as i64],
                )
                .log_failure("runstore budget alert");
                log::info!(
                    "{scope} ({period}) is at {}% of its limit: ${:.2} of ${:.2} estimated spend.",
                    spent.saturating_mul(100) / limit.max(1),
                    spent as f64 / 1e6,
                    limit as f64 / 1e6
                );
            }
        }
        Ok(())
    }

    /// Tokens and estimated cost of one run: totals plus a row per node and model.
    pub fn run_usage(&self, run_id: &str) -> Result<Value, String> {
        self.flush();
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare("SELECT node_id, model, COUNT(*), SUM(prompt_tokens), SUM(completion_tokens), SUM(cost_microusd) FROM usage WHERE run_id = ?1 GROUP BY node_id, model ORDER BY MIN(id)")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![run_id], |r| {
                Ok(json!({
                    "nodeId": r.get::<_, String>(0)?, "model": r.get::<_, String>(1)?, "calls": r.get::<_, i64>(2)?,
                    "promptTokens": r.get::<_, i64>(3)?, "completionTokens": r.get::<_, i64>(4)?, "costMicrousd": r.get::<_, i64>(5)?,
                }))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let (calls, prompt, completion, cost): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), COALESCE(SUM(cost_microusd),0) FROM usage WHERE run_id = ?1",
                params![run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(db_err)?;
        Ok(json!({
            "runId": run_id, "calls": calls, "promptTokens": prompt, "completionTokens": completion,
            "costMicrousd": cost, "costUsd": cost as f64 / 1e6, "breakdown": rows,
        }))
    }

    /// Usage between two instants, grouped by `model`, `workflow` or `day`.
    pub fn usage_summary(
        &self,
        since_ms: u64,
        until_ms: u64,
        group_by: &str,
    ) -> Result<Vec<Value>, String> {
        self.flush();
        let key = match group_by {
            "workflow" => "COALESCE(r.workflow_name, '')",
            "day" => "strftime('%Y-%m-%d', u.ts_ms / 1000, 'unixepoch')",
            "model" | "" => "u.model",
            _ => return Err("groupBy must be 'model', 'workflow' or 'day'".into()),
        };
        let conn = open_ro(&self.path)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {key} AS k, COUNT(*), COUNT(DISTINCT u.run_id), SUM(u.prompt_tokens), SUM(u.completion_tokens), SUM(u.cost_microusd)
                 FROM usage u LEFT JOIN runs r ON r.run_id = u.run_id WHERE u.ts_ms >= ?1 AND u.ts_ms < ?2 GROUP BY k ORDER BY k"
            ))
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![since_ms as i64, until_ms.min(i64::MAX as u64) as i64], |r| {
                Ok(json!({
                    "key": r.get::<_, String>(0)?, "calls": r.get::<_, i64>(1)?, "runs": r.get::<_, i64>(2)?,
                    "promptTokens": r.get::<_, i64>(3)?, "completionTokens": r.get::<_, i64>(4)?, "costMicrousd": r.get::<_, i64>(5)?,
                }))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }
}
