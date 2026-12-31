//! The counters `/metrics` shows, in Prometheus format.

use crate::inference;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct RuntimeMetrics {
    pub(super) started_at: std::time::Instant,
    pub http_requests_total: AtomicU64,
    pub auth_failures_total: AtomicU64,
    pub rpc_calls_total: AtomicU64,
    pub rpc_errors_total: AtomicU64,
    pub service_runs_started: AtomicU64,
    pub service_runs_completed: AtomicU64,
    pub service_runs_failed: AtomicU64,
    pub service_runs_exhausted: AtomicU64,
    pub service_runs_cancelled: AtomicU64,
}

impl Default for RuntimeMetrics {
    fn default() -> Self {
        Self {
            started_at: std::time::Instant::now(),
            http_requests_total: AtomicU64::new(0),
            auth_failures_total: AtomicU64::new(0),
            rpc_calls_total: AtomicU64::new(0),
            rpc_errors_total: AtomicU64::new(0),
            service_runs_started: AtomicU64::new(0),
            service_runs_completed: AtomicU64::new(0),
            service_runs_failed: AtomicU64::new(0),
            service_runs_exhausted: AtomicU64::new(0),
            service_runs_cancelled: AtomicU64::new(0),
        }
    }
}

impl RuntimeMetrics {
    pub fn render_prometheus(
        &self,
        harness_running: bool,
        agent_running: bool,
        active_services: usize,
        active_trigger_runs: usize,
    ) -> String {
        let uptime = self.started_at.elapsed().as_secs();
        let usage = inference::inference_usage_snapshot();
        let history_metrics = history_metrics();
        let mut text = format!(
            concat!(
                "# HELP loors_build_info Loors version metadata.\n",
                "# TYPE loors_build_info gauge\n",
                "loors_build_info{{version=\"{ver}\"}} 1\n",
                "# HELP loors_uptime_seconds Process uptime in seconds.\n",
                "# TYPE loors_uptime_seconds gauge\n",
                "loors_uptime_seconds {uptime}\n",
                "# HELP loors_http_requests_total Total HTTP requests handled.\n",
                "# TYPE loors_http_requests_total counter\n",
                "loors_http_requests_total {http_req}\n",
                "# TYPE loors_runstore_dropped_events_total counter\n",
                "loors_runstore_dropped_events_total {dropped_events}\n",
                "# HELP loors_auth_failures_total Total rejected authentication attempts.\n",
                "# TYPE loors_auth_failures_total counter\n",
                "loors_auth_failures_total {auth_fail}\n",
                "# HELP loors_rpc_calls_total Total RPC invocations handled.\n",
                "# TYPE loors_rpc_calls_total counter\n",
                "loors_rpc_calls_total {rpc_calls}\n",
                "# HELP loors_rpc_errors_total Total RPC invocations that returned an error.\n",
                "# TYPE loors_rpc_errors_total counter\n",
                "loors_rpc_errors_total {rpc_err}\n",
                "# HELP loors_harness_running Whether an interactive harness run is active.\n",
                "# TYPE loors_harness_running gauge\n",
                "loors_harness_running {harness_run}\n",
                "# HELP loors_agent_running Whether an agent chat turn is active.\n",
                "# TYPE loors_agent_running gauge\n",
                "loors_agent_running {agent_run}\n",
                "# HELP loors_trigger_services_active Number of active trigger services.\n",
                "# TYPE loors_trigger_services_active gauge\n",
                "loors_trigger_services_active {active_services}\n",
                "# HELP loors_trigger_runs_active Number of currently executing triggered runs.\n",
                "# TYPE loors_trigger_runs_active gauge\n",
                "loors_trigger_runs_active {active_trigger_runs}\n",
                "# HELP loors_service_runs_total Triggered service runs by outcome.\n",
                "# TYPE loors_service_runs_total counter\n",
                "loors_service_runs_total{{outcome=\"started\"}} {svc_started}\n",
                "loors_service_runs_total{{outcome=\"completed\"}} {svc_completed}\n",
                "loors_service_runs_total{{outcome=\"failed\"}} {svc_failed}\n",
                "loors_service_runs_total{{outcome=\"exhausted\"}} {svc_exhausted}\n",
                "loors_service_runs_total{{outcome=\"cancelled\"}} {svc_cancelled}\n",
                "# HELP loors_llm_calls_total Total LLM streaming calls completed.\n",
                "# TYPE loors_llm_calls_total counter\n",
                "loors_llm_calls_total {llm_calls}\n",
                "# HELP loors_llm_prompt_tokens_total Total LLM prompt tokens processed.\n",
                "# TYPE loors_llm_prompt_tokens_total counter\n",
                "loors_llm_prompt_tokens_total {llm_prompt}\n",
                "# HELP loors_llm_completion_tokens_total Total LLM completion tokens generated.\n",
                "# TYPE loors_llm_completion_tokens_total counter\n",
                "loors_llm_completion_tokens_total {llm_comp}\n",
                "# HELP loors_llm_estimated_cost_usd Estimated cumulative cloud LLM spend in USD.\n",
                "# TYPE loors_llm_estimated_cost_usd counter\n",
                "loors_llm_estimated_cost_usd {llm_cost:.6}\n",
            ),
            ver = env!("CARGO_PKG_VERSION"),
            uptime = uptime,
            dropped_events = crate::runstore::dropped_events(),
            http_req = self.http_requests_total.load(Ordering::Relaxed),
            auth_fail = self.auth_failures_total.load(Ordering::Relaxed),
            rpc_calls = self.rpc_calls_total.load(Ordering::Relaxed),
            rpc_err = self.rpc_errors_total.load(Ordering::Relaxed),
            harness_run = u8::from(harness_running),
            agent_run = u8::from(agent_running),
            active_services = active_services,
            active_trigger_runs = active_trigger_runs,
            svc_started = self.service_runs_started.load(Ordering::Relaxed),
            svc_completed = self.service_runs_completed.load(Ordering::Relaxed),
            svc_failed = self.service_runs_failed.load(Ordering::Relaxed),
            svc_exhausted = self.service_runs_exhausted.load(Ordering::Relaxed),
            svc_cancelled = self.service_runs_cancelled.load(Ordering::Relaxed),
            llm_calls = usage.calls,
            llm_prompt = usage.prompt_tokens,
            llm_comp = usage.completion_tokens,
            llm_cost = usage.estimated_cost_usd(),
        );
        text.push_str(&history_metrics);
        text
    }
}

/// Metrics that come from the run history: budgets and the trigger dead-letter queue.
pub(super) fn history_metrics() -> String {
    let mut out = String::new();
    if let Some(Ok(budgets)) = crate::runstore::with_current(|store| store.list_budgets()) {
        if !budgets.is_empty() {
            out.push_str("# HELP loors_budget_spent_ratio Estimated spend as a fraction of the budget limit.\n# TYPE loors_budget_spent_ratio gauge\n");
            for b in &budgets {
                let ratio = b.spent_microusd as f64 / b.limit_microusd.max(1) as f64;
                let scope = b.scope.replace(['\\', '"', '\n'], "_");
                out.push_str(&format!(
                    "loors_budget_spent_ratio{{scope=\"{scope}\",period=\"{}\"}} {ratio:.4}\n",
                    b.period
                ));
            }
        }
    }
    if let Some(Ok(counts)) = crate::runstore::with_current(|store| store.trigger_event_counts()) {
        if !counts.is_empty() {
            out.push_str("# HELP loors_trigger_events Stored trigger events by status (dead = dead-letter queue).\n# TYPE loors_trigger_events gauge\n");
            for (status, n) in counts {
                out.push_str(&format!(
                    "loors_trigger_events{{status=\"{status}\"}} {n}\n"
                ));
            }
        }
    }
    out
}
