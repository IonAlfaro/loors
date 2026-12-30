//! `loors up` and `loors daemon`: workflows that wait for their triggers.

use super::http::{respond, respond_json, ResponseOptions};
use super::metrics::RuntimeMetrics;
use super::rpc::resume_interrupted_runs;
use super::run::{apply_workflow_overrides, load_workflow_graph, HumanGatePolicy};
use super::shutdown_signal;
use crate::engine::executor::validate_workflow_graph;
use crate::engine::types::{EngineEvent, LogStreamKind, RunOutcomeKind};
use crate::engine::{EngineManager, HumanDecision, WorkflowGraph};
use crate::gateway::{ParsedRequest, Reply};
use crate::hardware::RuntimeBackendKind;
use crate::inference;
use crate::tools::shutdown_browser;
use crate::triggers::{
    parse_trigger_config, ConcurrencyPolicy, ServiceOverrides, TriggerEventSink, TriggerManager,
};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone)]
pub struct HeadlessServiceTarget {
    pub workflow_ref: String,
    pub service_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HeadlessServiceOptions {
    pub targets: Vec<HeadlessServiceTarget>,
    pub scan_dir: Option<PathBuf>,
    pub workspace: Option<String>,
    pub model: Option<String>,
    pub backend: RuntimeBackendKind,
    pub timeout_secs: Option<u64>,
    pub max_llm_calls: Option<u32>,
    pub concurrency: Option<ConcurrencyPolicy>,
    pub max_concurrent: Option<usize>,
    pub run_immediately: bool,
    pub on_human_gate: HumanGatePolicy,
    pub health_host: String,
    pub health_port: Option<u16>,
    pub jsonl: bool,
}

pub(super) fn derive_service_id(
    workflow_ref: &str,
    graph_name: &str,
    explicit: Option<&str>,
    used: &mut HashSet<String>,
) -> String {
    let raw_base = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let trimmed = graph_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .or_else(|| {
            Path::new(workflow_ref)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim_end_matches(".loors").to_string())
        })
        .unwrap_or_else(|| "service".to_string());

    let slug: String = raw_base
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let base = if slug.is_empty() {
        "service".to_string()
    } else {
        slug
    };
    if used.insert(base.clone()) {
        return base;
    }
    for idx in 2..10_000 {
        let candidate = format!("{base}-{idx}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!("{base}-{}", used.len() + 1)
}

pub(super) fn collect_service_targets(
    targets: &[HeadlessServiceTarget],
    scan_dir: Option<&Path>,
) -> Result<Vec<HeadlessServiceTarget>, String> {
    let mut all = targets.to_vec();
    if let Some(dir) = scan_dir {
        if !dir.is_dir() {
            return Err(format!(
                "Service workflow directory not found: {}",
                dir.display()
            ));
        }
        let mut found = Vec::new();
        let entries = fs::read_dir(dir)
            .map_err(|e| format!("Failed to read directory '{}': {e}", dir.display()))?;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let path = entry.path();
            let is_loors = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".loors.json"));
            if is_loors {
                found.push(path);
            }
        }
        found.sort();
        for path in found {
            all.push(HeadlessServiceTarget {
                workflow_ref: path.to_string_lossy().into_owned(),
                service_id: None,
            });
        }
    }
    if all.is_empty() {
        return Err(
            "No workflows specified. Pass one or more .loors.json paths/names or --dir <folder>."
                .into(),
        );
    }
    Ok(all)
}

pub(super) fn endpoints_conflict(a: &(String, u16), b: &(String, u16)) -> bool {
    if a.1 != b.1 {
        return false;
    }
    a.0.eq_ignore_ascii_case(&b.0)
        || matches!(a.0.as_str(), "0.0.0.0" | "::" | "[::]")
        || matches!(b.0.as_str(), "0.0.0.0" | "::" | "[::]")
}

pub(super) async fn handle_service_health_connection(
    stream: TcpStream,
    triggers: TriggerManager,
    metrics: Arc<RuntimeMetrics>,
) -> std::io::Result<()> {
    crate::gateway::serve_connection(stream, move |req, _info| {
        let triggers = triggers.clone();
        let metrics = metrics.clone();
        async move { service_health_reply(&req, &triggers, &metrics).await }
    })
    .await
}

pub(super) async fn service_health_reply(
    req: &ParsedRequest,
    triggers: &TriggerManager,
    metrics: &RuntimeMetrics,
) -> Reply {
    let opts = ResponseOptions {
        keep_alive: false,
        hsts: false,
    };
    let mut out = Reply::default();
    metrics.http_requests_total.fetch_add(1, Ordering::Relaxed);
    if req.method == "GET" && matches!(req.path.as_str(), "/health" | "/api/health") {
        let status = triggers.status();
        let usage = inference::inference_usage_snapshot();
        respond_json(
            &mut out,
            200,
            &json!({
                "ok": true,
                "mode": "service-daemon",
                "version": env!("CARGO_PKG_VERSION"),
                "activeRuns": triggers.active_run_count(),
                "services": status.services,
                "usage": {
                    "calls": usage.calls,
                    "promptTokens": usage.prompt_tokens,
                    "completionTokens": usage.completion_tokens,
                    "estimatedCostUsd": usage.estimated_cost_usd(),
                },
            }),
            opts,
        );
    } else if req.method == "GET" && matches!(req.path.as_str(), "/metrics" | "/api/metrics") {
        let status = triggers.status();
        let active_runs = triggers.active_run_count();
        let body =
            metrics.render_prometheus(active_runs > 0, false, status.services.len(), active_runs);
        respond(
            &mut out,
            200,
            "text/plain; version=0.0.4; charset=utf-8",
            body.as_bytes(),
            opts,
        );
    } else {
        respond_json(
            &mut out,
            404,
            &json!({ "ok": false, "error": "Use GET /health or GET /metrics" }),
            opts,
        );
    }
    out
}

/// Loads, overrides and validates every workflow, gives each a unique service id and checks
/// that no two of them (or the health endpoint) want the same port.
fn prepare_services(
    opts: &HeadlessServiceOptions,
    targets: &[HeadlessServiceTarget],
) -> Result<Vec<(String, WorkflowGraph)>, String> {
    let mut used_ids = HashSet::new();
    let mut bound_endpoints: Vec<((String, u16), String)> = Vec::new();
    if let Some(hp) = opts.health_port {
        bound_endpoints.push((
            (opts.health_host.clone(), hp),
            "health-endpoint".to_string(),
        ));
    }

    let mut prepared = Vec::with_capacity(targets.len());
    for target in targets {
        let mut graph = load_workflow_graph(&target.workflow_ref)?;
        apply_workflow_overrides(
            &mut graph,
            opts.workspace.as_deref(),
            None,
            opts.model.as_deref(),
            opts.timeout_secs,
            opts.max_llm_calls,
        );
        validate_workflow_graph(&graph)
            .map_err(|err| format!("workflow '{}' invalid: {err}", target.workflow_ref))?;
        let parsed = parse_trigger_config(&graph)
            .map_err(|err| format!("workflow '{}' trigger invalid: {err}", target.workflow_ref))?;
        let service_id = derive_service_id(
            &target.workflow_ref,
            &graph.name,
            target.service_id.as_deref(),
            &mut used_ids,
        );
        if let Some(ep) = parsed.spec.bind_endpoint() {
            if let Some((_, existing_owner)) = bound_endpoints
                .iter()
                .find(|(existing, _)| endpoints_conflict(existing, &ep))
            {
                return Err(format!(
                    "port conflict on {}:{} between '{}' and '{}'",
                    ep.0, ep.1, existing_owner, service_id
                ));
            }
            bound_endpoints.push((ep, service_id.clone()));
        }
        prepared.push((service_id, graph));
    }
    Ok(prepared)
}

/// Starts the `/health` and `/metrics` listener, when a port was asked for.
async fn spawn_health_endpoint(
    opts: &HeadlessServiceOptions,
    triggers: &TriggerManager,
    metrics: &Arc<RuntimeMetrics>,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    let Some(hp) = opts.health_port else {
        return Ok(None);
    };
    let addr = format!("{}:{hp}", opts.health_host);
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|err| format!("failed to bind health endpoint on {addr}: {err}"))?;
    let triggers_h = triggers.clone();
    let metrics_h = metrics.clone();
    Ok(Some(tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(32));
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(crate::gateway::ACCEPT_RETRY_PAUSE).await;
                continue;
            };
            let Ok(permit) = sem.clone().try_acquire_owned() else {
                continue;
            };
            let tr = triggers_h.clone();
            let mt = metrics_h.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = handle_service_health_connection(stream, tr, mt).await;
            });
        }
    })))
}

fn count_run_metrics(metrics: &RuntimeMetrics, ev: &EngineEvent) {
    let counter = match ev {
        EngineEvent::RunStarted { .. } => &metrics.service_runs_started,
        EngineEvent::RunFinished { outcome, .. } => match outcome {
            RunOutcomeKind::Completed => &metrics.service_runs_completed,
            RunOutcomeKind::Failed => &metrics.service_runs_failed,
            RunOutcomeKind::Exhausted => &metrics.service_runs_exhausted,
            RunOutcomeKind::Cancelled => &metrics.service_runs_cancelled,
        },
        _ => return,
    };
    counter.fetch_add(1, Ordering::Relaxed);
}

/// Decides a waiting human gate the way the service was told to, unless it has a chat channel
/// where a person will answer.
fn apply_human_gate_policy(
    engine: &EngineManager,
    policy: HumanGatePolicy,
    jsonl: bool,
    tab_id: &str,
    ev: &EngineEvent,
) {
    let EngineEvent::HumanGateWaiting {
        request_id,
        node_title,
        external_channels,
        ..
    } = ev
    else {
        return;
    };
    // A gate with a chat channel is decided there, not by the blanket policy.
    if !external_channels.is_empty() {
        if !jsonl {
            eprintln!(
                "[{tab_id}] Human gate '{node_title}' waiting for a reply via {}",
                external_channels.join(", ")
            );
        }
        return;
    }
    match policy {
        HumanGatePolicy::Fail => {
            if !jsonl {
                eprintln!(
                    "[{tab_id}] Human gate '{node_title}' hit (--on-human-gate=fail); stopping run"
                );
            }
            let _ = engine.stop_run_for(Some(tab_id));
        }
        HumanGatePolicy::Approve => {
            let _ = engine.resolve_human_gate_for(
                Some(tab_id),
                HumanDecision {
                    request_id: request_id.clone(),
                    approved: true,
                    feedback: None,
                    channel: Some("policy".to_string()),
                    decided_by: Some("service policy: approve".to_string()),
                    data: None,
                },
            );
        }
        HumanGatePolicy::Reject => {
            let _ = engine.resolve_human_gate_for(
                Some(tab_id),
                HumanDecision {
                    request_id: request_id.clone(),
                    approved: false,
                    feedback: Some("Rejected automatically by service policy".to_string()),
                    channel: Some("policy".to_string()),
                    decided_by: Some("service policy: reject".to_string()),
                    data: None,
                },
            );
        }
    }
}

/// Prints an event as a JSON line, or as the short human-readable form.
fn print_service_event(jsonl: bool, tab_id: &str, ev: &EngineEvent) {
    if jsonl {
        if let Ok(line) = serde_json::to_string(&json!({ "tabId": tab_id, "event": ev })) {
            println!("{line}");
        }
        return;
    }
    match ev {
        EngineEvent::RunStarted {
            run_id,
            workflow_name,
        } => {
            eprintln!("[{tab_id}] Run {run_id} started ({workflow_name})");
        }
        EngineEvent::RunFinished {
            run_id,
            outcome,
            summary,
            ..
        } => {
            eprintln!("[{tab_id}] Run {run_id} finished ({outcome:?}): {summary}");
        }
        EngineEvent::NodeLog {
            node_title,
            stream: LogStreamKind::Stderr | LogStreamKind::System,
            text,
            ..
        } => {
            eprintln!("[{tab_id}][{node_title}] {text}");
        }
        _ => {}
    }
}

fn service_event_sink(
    engine: &EngineManager,
    metrics: &Arc<RuntimeMetrics>,
    on_human_gate: HumanGatePolicy,
    jsonl: bool,
) -> TriggerEventSink {
    let engine = engine.clone();
    let metrics = metrics.clone();
    Arc::new(move |tab_id, ev| {
        count_run_metrics(&metrics, &ev);
        apply_human_gate_policy(&engine, on_human_gate, jsonl, &tab_id, &ev);
        print_service_event(jsonl, &tab_id, &ev);
    })
}

/// Tells the person (or the JSON consumer) which services are up.
fn announce_services(
    opts: &HeadlessServiceOptions,
    started: &[crate::triggers::TriggerServiceStatus],
) {
    if opts.jsonl {
        println!(
            "{}",
            json!({
                "type": "services_ready",
                "version": env!("CARGO_PKG_VERSION"),
                "healthEndpoint": opts.health_port.map(|p| format!("http://{}:{p}/health", opts.health_host)),
                "services": started,
            })
        );
        return;
    }
    eprintln!(
        "Loors Service Runner v{} — {} workflow service(s) active",
        env!("CARGO_PKG_VERSION"),
        started.len()
    );
    for svc in started {
        eprintln!(
            "  [{}] {} — {} (policy={:?})",
            svc.id, svc.workflow_name, svc.detail, svc.concurrency
        );
    }
    if let Some(hp) = opts.health_port {
        eprintln!("  Health    : http://{}:{hp}/health", opts.health_host);
        eprintln!("  Metrics   : http://{}:{hp}/metrics", opts.health_host);
    }
    eprintln!("  Press Ctrl+C or send SIGTERM to stop cleanly.");
}

/// Runs one or more self-contained Loors workflows as independent background services
/// driven by their own embedded `trigger` nodes (cron, interval, webhook, telegram, email).
pub async fn run_workflow_services(opts: HeadlessServiceOptions) -> i32 {
    let prepared = match collect_service_targets(&opts.targets, opts.scan_dir.as_deref())
        .and_then(|targets| prepare_services(&opts, &targets))
    {
        Ok(prepared) => prepared,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let engine = EngineManager::default();
    let triggers = TriggerManager::default();
    let metrics = Arc::new(RuntimeMetrics::default());

    let health_task = match spawn_health_endpoint(&opts, &triggers, &metrics).await {
        Ok(task) => task,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let jsonl = opts.jsonl;
    let sink = service_event_sink(&engine, &metrics, opts.on_human_gate, jsonl);
    let overrides = ServiceOverrides {
        concurrency: opts.concurrency,
        max_concurrent: opts.max_concurrent,
        run_immediately: opts.run_immediately,
    };

    let mut started = Vec::with_capacity(prepared.len());
    for (service_id, graph) in prepared {
        match triggers
            .start_workflow_service(
                service_id.clone(),
                graph,
                opts.backend.clone(),
                engine.clone(),
                sink.clone(),
                overrides.clone(),
            )
            .await
        {
            Ok(status) => started.push(status),
            Err(err) => {
                eprintln!("error: failed to start service '{service_id}': {err}");
                triggers.stop_all();
                if let Some(h) = health_task {
                    h.abort();
                }
                engine.llama.shutdown().await;
                shutdown_browser().await;
                return 1;
            }
        }
    }

    resume_interrupted_runs(&engine, opts.backend.clone(), {
        let sink = sink.clone();
        Arc::new(move |tab: &str, ev| sink(tab.to_string(), ev))
    });
    announce_services(&opts, &started);

    shutdown_signal().await;

    if !jsonl {
        eprintln!("\n[loors-service] Shutdown signal received — draining active runs...");
    }
    if let Some(h) = health_task {
        h.abort();
    }
    triggers.stop_all();
    if triggers.active_run_count() > 0 {
        triggers.wait_for_active_runs(Duration::from_secs(10)).await;
    }
    if triggers.active_run_count() > 0 {
        let _ = engine.stop_run();
        triggers.wait_for_active_runs(Duration::from_secs(3)).await;
    }
    engine.llama.shutdown().await;
    shutdown_browser().await;
    0
}
