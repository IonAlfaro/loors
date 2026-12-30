//! Triggers: starting and stopping each kind, and the events they stored.

use crate::engine::WorkflowGraph;
use crate::headless::rpc::{get_opt_str, get_str, make_headless_trigger_sink, parse_backend};
use crate::headless::HeadlessState;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "list_trigger_events" => {
            let num = |key: &str, default: u64| {
                args.get(key).and_then(Value::as_u64).unwrap_or(default) as usize
            };
            let service = get_opt_str(args, &["serviceId", "service_id"]);
            let status = get_opt_str(args, &["status"]);
            let (limit, offset) = (num("limit", 50), num("offset", 0));
            crate::runstore::with_current(|store| {
                store.list_trigger_events(service.as_deref(), status.as_deref(), limit, offset)
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows))
        }
        "retry_trigger_event" | "discard_trigger_event" => {
            let id = get_str(args, &["eventId", "event_id"]);
            if id.is_empty() {
                return Err(format!("{cmd} needs an eventId"));
            }
            let changed = crate::runstore::with_current(|store| {
                if cmd == "retry_trigger_event" {
                    store.retry_trigger_event(&id)
                } else {
                    store.discard_trigger_event(&id)
                }
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if changed {
                Ok(json!({ "eventId": id }))
            } else {
                Err("The event does not exist or is not in a state that allows this.".into())
            }
        }
        "get_trigger_status" => Ok(json!(state.triggers.status())),
        "start_webhook_trigger" => {
            let port_u64 = args.get("port").and_then(Value::as_u64).unwrap_or(14290);
            let port = u16::try_from(port_u64)
                .ok()
                .filter(|&p| p > 0)
                .ok_or("Invalid webhook port")?;
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let auth_token = get_opt_str(args, &["authToken", "auth_token"]);
            let url = state
                .triggers
                .start_webhook(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    port,
                    graph,
                    backend,
                    auth_token,
                )
                .await?;
            Ok(json!(url))
        }
        "stop_webhook_trigger" => {
            state.triggers.stop_webhook();
            Ok(json!(null))
        }
        "start_interval_trigger" => {
            let minutes = args.get("minutes").and_then(Value::as_u64).unwrap_or(30);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_interval(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    minutes,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_interval_trigger" => {
            state.triggers.stop_interval();
            Ok(json!(null))
        }
        "start_cron_trigger" => {
            let cron_expr = get_str(args, &["cronExpr", "cron_expr"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_cron(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    cron_expr,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_cron_trigger" => {
            state.triggers.stop_cron();
            Ok(json!(null))
        }
        "start_slack_trigger" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let status = state
                .triggers
                .start_slack(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    graph,
                    parse_backend(args),
                )
                .await?;
            Ok(json!(status))
        }
        "start_telegram_trigger" => {
            let bot_token = get_str(args, &["botToken", "bot_token"]);
            let allowed_chat_id = get_str(args, &["allowedChatId", "allowed_chat_id"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            state
                .triggers
                .start_telegram(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    bot_token,
                    allowed_chat_id,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_telegram_trigger" => {
            state.triggers.stop_telegram();
            Ok(json!(null))
        }
        "start_email_trigger" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let svc = state
                .triggers
                .start_email_from_graph(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(svc))
        }
        "stop_email_trigger" => {
            state.triggers.stop_email();
            Ok(json!(null))
        }
        "stop_trigger_service" => {
            let service_id = get_opt_str(args, &["serviceId", "service_id"]);
            match service_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(id) => {
                    state.triggers.stop_service(id);
                }
                None => state.triggers.stop_all(),
            }
            Ok(json!(null))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
