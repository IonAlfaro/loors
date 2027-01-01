//! The history of runs, the files they kept, and what they cost.

use crate::headless::rpc::{get_str, parse_backend};
use crate::headless::HeadlessState;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "list_miniapps" | "save_miniapp" | "list_miniapp_outputs" => {
            let cmd = cmd.to_string();
            let args = args.clone();
            tokio::task::spawn_blocking(move || {
                let store =
                    crate::runstore::global().ok_or("The workflow app store is unavailable.")?;
                match cmd.as_str() {
                    "list_miniapps" => Ok(json!(store.list_miniapps()?)),
                    "save_miniapp" => {
                        let app =
                            serde_json::from_value(args.get("app").cloned().unwrap_or(Value::Null))
                                .map_err(|e| format!("Invalid workflow app document: {e}"))?;
                        store.save_miniapp(app)?;
                        Ok(Value::Null)
                    }
                    _ => {
                        let id = get_str(&args, &["appId"]);
                        let after_seq = args.get("afterSeq").and_then(Value::as_u64).unwrap_or(0);
                        Ok(json!(store.miniapp_outputs(&id, after_seq)?))
                    }
                }
            })
            .await
            .map_err(|e| e.to_string())?
        }
        "list_run_artifacts" => {
            let run_id = get_str(args, &["runId", "run_id"]);
            Ok(json!(crate::engine::artifacts::list(
                &crate::engine::artifacts::base(),
                &run_id
            )))
        }
        "resume_run" | "replay_run" => {
            use crate::engine::resume::{resume_run, ResumePolicy, ResumeReport};
            let run_id = get_str(args, &["runId", "run_id"]);
            if run_id.is_empty() {
                return Err("resume_run needs a runId".into());
            }
            let policy = if args.get("force").and_then(Value::as_bool).unwrap_or(false) {
                ResumePolicy::All
            } else {
                ResumePolicy::Safe
            };
            let backend = parse_backend(args);
            let st = state.clone();
            let sink_state = state.clone();
            let sink: crate::engine::resume::ResumeSink = Arc::new(move |tab: &str, ev| {
                let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("tabId".to_string(), json!(tab));
                }
                sink_state.emit_event("loors://engine-event", val);
            });
            let report = tokio::task::spawn_blocking(move || {
                crate::runstore::with_current(|store| {
                    resume_run(store, &st.engine, backend, &run_id, policy, &sink, true)
                })
            })
            .await
            .map_err(|e| format!("Resume failed: {e}"))?
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?;
            match report {
                ResumeReport::Started { run_id } => Ok(json!({ "resumed": true, "runId": run_id })),
                ResumeReport::Skipped { reason, .. } => Err(reason),
            }
        }
        "list_runs" | "get_run" | "get_run_events" => {
            let Some(store) = crate::runstore::global() else {
                return Err("Run history is disabled (LOORS_RUN_STORE=off).".into());
            };
            let num =
                |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default);
            let cmd = cmd.to_string();
            let run_id = get_str(args, &["runId", "run_id"]);
            let status = get_str(args, &["status"]);
            let (limit, offset, after_seq) = (
                num("limit", 50) as usize,
                num("offset", 0) as usize,
                num("afterSeq", 0),
            );
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                match cmd.as_str() {
                    "list_runs" => Ok(json!(store.list_runs(
                        limit,
                        offset,
                        Some(status.as_str())
                    )?)),
                    "get_run" => Ok(json!(store.get_run(&run_id)?)),
                    _ => Ok(json!(store.run_events(&run_id, after_seq, limit.max(1))?)),
                }
            })
            .await
            .map_err(|e| format!("Run history query failed: {e}"))?
        }
        "get_run_usage" => {
            let run_id = get_str(args, &["runId", "run_id"]);
            crate::runstore::with_current(|store| store.run_usage(&run_id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
        }
        "get_usage_summary" => {
            let since = args.get("sinceMs").and_then(Value::as_u64).unwrap_or(0);
            let until = args
                .get("untilMs")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX);
            let group = get_str(args, &["groupBy", "group_by"]);
            crate::runstore::with_current(|store| store.usage_summary(since, until, &group))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "list_budgets" => crate::runstore::with_current(|store| store.list_budgets())
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows)),
        "set_budget" => {
            let scope = get_str(args, &["scope"]);
            let period = get_str(args, &["period"]);
            let limit_usd = args.get("limitUsd").and_then(Value::as_f64).unwrap_or(0.0);
            if !limit_usd.is_finite() || limit_usd <= 0.0 {
                return Err("limitUsd must be a number greater than 0".into());
            }
            let alert_pct = args
                .get("alertPct")
                .and_then(Value::as_u64)
                .unwrap_or(80)
                .min(100) as u32;
            let limit_microusd = (limit_usd * 1_000_000.0).round() as u64;
            let id = crate::runstore::with_current(|store| {
                store.set_budget(&scope, &period, limit_microusd, alert_pct)
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            Ok(json!({ "id": id }))
        }
        "delete_budget" => {
            let id = args
                .get("id")
                .and_then(Value::as_i64)
                .ok_or("delete_budget needs a numeric id")?;
            let removed = crate::runstore::with_current(|store| store.delete_budget(id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if removed {
                Ok(json!({ "id": id }))
            } else {
                Err("No such budget.".into())
            }
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
