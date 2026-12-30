//! Triggers started from the Studio.

use super::services::{graph_with_trigger, quiet_sink};
use super::*;
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use serde_json::json;
use std::collections::HashMap;

fn graph() -> WorkflowGraph {
    graph_with_trigger(HashMap::from([("triggerType".into(), json!("manual"))]))
}

#[tokio::test]
pub(super) async fn webhook_rejects_a_missing_or_short_token_without_starting_anything() {
    for token in [None, Some("short".to_string())] {
        let manager = TriggerManager::default();
        let error = manager
            .start_webhook(
                EngineManager::default(),
                quiet_sink(),
                0,
                graph(),
                RuntimeBackendKind::Cpu,
                token,
            )
            .await
            .unwrap_err();
        assert!(error.contains("authentication token"), "{error}");
        assert!(!manager.status().webhook_running);
    }
}

#[tokio::test]
pub(super) async fn cron_rejects_an_invalid_expression_without_starting_anything() {
    let manager = TriggerManager::default();
    let error = manager
        .start_cron(
            EngineManager::default(),
            quiet_sink(),
            "not a cron expression".into(),
            graph(),
            RuntimeBackendKind::Cpu,
        )
        .await
        .unwrap_err();
    assert!(!error.is_empty());
    assert!(manager.status().services.is_empty());
}

#[tokio::test]
pub(super) async fn interval_clamps_zero_minutes_to_one_and_can_be_stopped() {
    let manager = TriggerManager::default();
    manager
        .start_interval(
            EngineManager::default(),
            quiet_sink(),
            0,
            graph(),
            RuntimeBackendKind::Cpu,
        )
        .await
        .unwrap();
    let status = manager.status();
    assert!(status.interval_running);
    assert_eq!(status.interval_minutes, 1);
    manager.stop_interval();
    assert!(!manager.status().interval_running);
    manager.stop_all();
}
