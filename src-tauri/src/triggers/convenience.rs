//! Starting a trigger of each kind from the Studio, with its settings as arguments.

use super::config::telegram_schedule;

use super::config::parse_trigger_config;
use super::cron;
use super::http::SignatureScheme;
use super::manager::{RunTarget, TriggerManager};
use super::types::{
    parse_csv_list, trigger_concurrency, validate_trigger_token, ConcurrencyPolicy,
    ServiceOverrides, TriggerEventSink, TriggerServiceStatus, TriggerSpec, DESKTOP_CRON_ID,
    DESKTOP_EMAIL_ID, DESKTOP_INTERVAL_ID, DESKTOP_SLACK_ID, DESKTOP_TELEGRAM_ID,
    DESKTOP_WEBHOOK_ID,
};
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::secrets::expand_env_vars;

impl TriggerManager {
    // --- Backward-compatible Desktop / RPC convenience methods ---

    pub async fn start_webhook(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        port: u16,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        auth_token: Option<String>,
    ) -> Result<String, String> {
        let raw = auth_token.unwrap_or_default();
        let token = validate_trigger_token(&raw, "Webhook")?;
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Queue)?;
        self.start_spec(
            DESKTOP_WEBHOOK_ID.to_string(),
            TriggerSpec::Webhook {
                host: "127.0.0.1".to_string(),
                port,
                auth_token: token,
                signing_secret: None,
                signature_scheme: SignatureScheme::Loors,
            },
            (policy, limit),
            false,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await?;
        Ok(format!("http://127.0.0.1:{port}/trigger"))
    }

    pub async fn start_interval(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        minutes: u64,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let mins = minutes.max(1);
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Skip)?;
        self.start_spec(
            DESKTOP_INTERVAL_ID.to_string(),
            TriggerSpec::Interval {
                minutes: mins,
                run_on_start: false,
            },
            (policy, limit),
            false,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await?;
        Ok(())
    }

    /// Slack reads its tokens and allow lists from the graph's trigger node.
    pub async fn start_slack(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<TriggerServiceStatus, String> {
        self.start_workflow_service(
            DESKTOP_SLACK_ID.to_string(),
            graph,
            backend,
            engine,
            emit,
            ServiceOverrides::default(),
        )
        .await
    }

    pub async fn start_cron(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        cron_expr: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let schedule = cron::CronSchedule::parse(&cron_expr)?;
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Skip)?;
        self.start_spec(
            DESKTOP_CRON_ID.to_string(),
            TriggerSpec::Cron {
                schedule,
                run_on_start: false,
            },
            (policy, limit),
            false,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await?;
        Ok(())
    }

    pub async fn start_telegram(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        bot_token: String,
        allowed_chat_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<(), String> {
        let token = expand_env_vars(&bot_token).trim().to_string();
        if token.is_empty() {
            return Err("The Telegram Bot Token is missing in the Trigger node.".to_string());
        }
        let allowed = parse_csv_list(&allowed_chat_id);
        if allowed.is_empty() {
            return Err("The allowed Chat ID is missing in the Telegram Trigger node.".to_string());
        }
        let (policy, limit) = trigger_concurrency(&graph, ConcurrencyPolicy::Queue)?;
        let schedule = graph
            .nodes
            .iter()
            .find(|n| n.data.kind == crate::engine::types::NodeKind::Trigger)
            .map(|n| telegram_schedule(&n.data.config))
            .unwrap_or_default();
        self.start_spec(
            DESKTOP_TELEGRAM_ID.to_string(),
            TriggerSpec::Telegram {
                bot_token: token,
                allowed_chat_ids: allowed,
                schedule,
            },
            (policy, limit),
            false,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await?;
        Ok(())
    }

    pub async fn start_email_from_graph(
        &self,
        engine: EngineManager,
        emit: TriggerEventSink,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
    ) -> Result<TriggerServiceStatus, String> {
        let parsed = parse_trigger_config(&graph)?;
        if !matches!(
            parsed.spec,
            TriggerSpec::EmailWebhook { .. }
                | TriggerSpec::EmailPollApi { .. }
                | TriggerSpec::EmailImap { .. }
        ) {
            return Err("The workflow trigger node is not configured for email".into());
        }
        self.start_spec(
            DESKTOP_EMAIL_ID.to_string(),
            parsed.spec,
            (parsed.concurrency, parsed.max_concurrent),
            false,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await
    }
}
