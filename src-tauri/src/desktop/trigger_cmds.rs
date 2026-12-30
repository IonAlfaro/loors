//! Commands that start and stop triggers from the Studio.

use super::workflow_commands::EngineTabEvent;
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::triggers;
use crate::triggers::{TriggerManager, TriggerStatus};
use tauri::{AppHandle, Emitter, State};

pub(super) fn make_tauri_trigger_sink(app: AppHandle) -> triggers::TriggerEventSink {
    std::sync::Arc::new(move |tab_id, event| {
        use crate::engine::types::{EngineEvent, NodeStatusKind, RunOutcomeKind};
        let entry = match &event {
            EngineEvent::RunStarted { .. } => Some(("INFO", "Workflow started")),
            EngineEvent::RunFinished {
                outcome: RunOutcomeKind::Failed,
                ..
            } => Some(("ERROR", "Workflow failed")),
            EngineEvent::RunFinished {
                outcome: RunOutcomeKind::Exhausted,
                ..
            } => Some(("WARN", "Workflow exhausted its iteration budget")),
            EngineEvent::RunFinished { .. } => Some(("INFO", "Workflow ended")),
            EngineEvent::NodeStatus {
                status: NodeStatusKind::Error,
                ..
            } => Some(("ERROR", "Workflow node reported an error")),
            _ => None,
        };
        if let Some((level, message)) = entry {
            let _ = crate::diagnostics::record(level, "workflow", message);
        }
        let _ = app.emit("loors://engine-event", EngineTabEvent { tab_id, event });
    })
}

#[tauri::command]
pub(super) fn get_trigger_status(triggers: State<'_, TriggerManager>) -> TriggerStatus {
    triggers.status()
}

#[tauri::command]
pub(super) async fn start_webhook_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    port: u16,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
    auth_token: Option<String>,
) -> Result<String, String> {
    triggers
        .start_webhook(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            port,
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
            auth_token,
        )
        .await
}

#[tauri::command]
pub(super) fn stop_webhook_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_webhook();
    Ok(())
}

#[tauri::command]
pub(super) async fn start_interval_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    minutes: u64,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<(), String> {
    triggers
        .start_interval(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            minutes,
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
        )
        .await
}

#[tauri::command]
pub(super) fn stop_interval_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_interval();
    Ok(())
}

#[tauri::command]
pub(super) async fn start_cron_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    cron_expr: String,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<(), String> {
    triggers
        .start_cron(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            cron_expr,
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
        )
        .await
}

#[tauri::command]
pub(super) fn stop_cron_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_cron();
    Ok(())
}

#[tauri::command]
pub(super) async fn start_telegram_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    bot_token: String,
    allowed_chat_id: Option<String>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<(), String> {
    triggers
        .start_telegram(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            bot_token,
            allowed_chat_id.unwrap_or_default(),
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
        )
        .await
}

#[tauri::command]
pub(super) fn stop_telegram_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_telegram();
    Ok(())
}

#[tauri::command]
pub(super) async fn start_slack_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<triggers::TriggerServiceStatus, String> {
    triggers
        .start_slack(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
        )
        .await
}

#[tauri::command]
pub(super) async fn start_email_trigger(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    triggers: State<'_, TriggerManager>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<triggers::TriggerServiceStatus, String> {
    triggers
        .start_email_from_graph(
            engine.inner().clone(),
            make_tauri_trigger_sink(app),
            graph,
            backend.unwrap_or(RuntimeBackendKind::Auto),
        )
        .await
}

#[tauri::command]
pub(super) fn stop_email_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_email();
    Ok(())
}

#[tauri::command]
pub(super) fn stop_trigger_service(
    triggers: State<'_, TriggerManager>,
    service_id: Option<String>,
) -> Result<(), String> {
    match service_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => {
            triggers.stop_service(id);
        }
        None => triggers.stop_all(),
    }
    Ok(())
}
