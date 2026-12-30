//! Runs a workflow or a test suite from the command line.

use super::shutdown_signal;
use crate::engine::executor::{missing_required_settings, validate_workflow_graph};
use crate::engine::types::NodeKind;
use crate::engine::types::{EngineEvent, RunOutcomeKind};
use crate::engine::{EngineManager, HumanDecision, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::inference;
use crate::tools::shutdown_browser;
use crate::triggers::parse_trigger_config;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HumanGatePolicy {
    #[default]
    Fail,
    Approve,
    Reject,
}

impl HumanGatePolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fail" => Ok(Self::Fail),
            "approve" => Ok(Self::Approve),
            "reject" => Ok(Self::Reject),
            other => Err(format!(
                "Invalid --on-human-gate policy '{other}' (expected fail, approve, or reject)"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HeadlessRunOptions {
    pub workflow_ref: String,
    pub workspace: Option<String>,
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub backend: RuntimeBackendKind,
    pub timeout_secs: Option<u64>,
    pub max_llm_calls: Option<u32>,
    pub on_human_gate: HumanGatePolicy,
    pub output_file: Option<PathBuf>,
    pub jsonl: bool,
    pub quiet: bool,
}

pub(super) fn graph_uses_local_model(graph: &WorkflowGraph) -> bool {
    for node in &graph.nodes {
        match node.data.kind {
            NodeKind::LocalModel => {
                if let Some(path) = node.setting("modelPath").and_then(Value::as_str) {
                    let trimmed = path.trim();
                    if !trimmed.is_empty() && !inference::cloud::is_cloud_model(trimmed) {
                        return true;
                    }
                }
            }
            NodeKind::Swarm => {
                let workers = match node.setting("workers") {
                    Some(Value::Array(arr)) => arr.clone(),
                    Some(Value::String(raw)) => {
                        serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default()
                    }
                    _ => Vec::new(),
                };
                for worker in workers {
                    if let Some(path) = worker.get("modelPath").and_then(Value::as_str) {
                        let trimmed = path.trim();
                        if !trimmed.is_empty() && !inference::cloud::is_cloud_model(trimmed) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn apply_workflow_overrides(
    graph: &mut WorkflowGraph,
    workspace: Option<&str>,
    prompt: Option<&str>,
    model: Option<&str>,
    timeout_secs: Option<u64>,
    max_llm_calls: Option<u32>,
) {
    for node in &mut graph.nodes {
        match node.data.kind {
            NodeKind::TaskInput => {
                if let Some(ws) = workspace {
                    node.data.config.insert("workspace".to_string(), json!(ws));
                }
                if let Some(p) = prompt {
                    node.data.config.insert("prompt".to_string(), json!(p));
                }
                if let Some(secs) = timeout_secs {
                    node.data
                        .config
                        .insert("maxRunSeconds".to_string(), json!(secs));
                }
                if let Some(max_calls) = max_llm_calls {
                    node.data
                        .config
                        .insert("maxLlmCalls".to_string(), json!(max_calls));
                }
            }
            NodeKind::Trigger => {
                if let Some(ws) = workspace {
                    node.data.config.insert("workspace".to_string(), json!(ws));
                }
                if let Some(p) = prompt {
                    node.data
                        .config
                        .insert("payloadTemplate".to_string(), json!(p));
                }
                if let Some(secs) = timeout_secs {
                    node.data
                        .config
                        .insert("maxRunSeconds".to_string(), json!(secs));
                }
                if let Some(max_calls) = max_llm_calls {
                    node.data
                        .config
                        .insert("maxLlmCalls".to_string(), json!(max_calls));
                }
            }
            NodeKind::Workspace => {
                if let Some(ws) = workspace {
                    node.data.config.insert("path".to_string(), json!(ws));
                }
            }
            NodeKind::LocalModel => {
                if let Some(m) = model {
                    node.data.config.insert("modelPath".to_string(), json!(m));
                }
            }
            NodeKind::Swarm => {
                if let Some(m) = model {
                    if let Some(workers_val) = node.data.config.get_mut("workers") {
                        if let Some(arr) = workers_val.as_array_mut() {
                            for worker in arr {
                                if let Some(obj) = worker.as_object_mut() {
                                    obj.insert("modelPath".to_string(), json!(m));
                                }
                            }
                        } else if let Some(raw) = workers_val.as_str() {
                            if let Ok(mut parsed) = serde_json::from_str::<Vec<Value>>(raw) {
                                for worker in &mut parsed {
                                    if let Some(obj) = worker.as_object_mut() {
                                        obj.insert("modelPath".to_string(), json!(m));
                                    }
                                }
                                if let Ok(updated) = serde_json::to_string(&parsed) {
                                    *workers_val = json!(updated);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn load_workflow_graph(workflow_ref: &str) -> Result<WorkflowGraph, String> {
    let direct = Path::new(workflow_ref);
    let raw = if direct.is_file() {
        fs::read_to_string(direct)
            .map_err(|e| format!("Failed to read workflow '{}': {e}", direct.display()))?
    } else {
        let saved = crate::workflow_library::list_saved_workflows_blocking();
        let needle = workflow_ref.trim().to_ascii_lowercase();
        let found = saved
            .into_iter()
            .find(|w| {
                w.name.to_ascii_lowercase() == needle
                    || Path::new(&w.path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_ascii_lowercase() == needle)
                        .unwrap_or(false)
            })
            .ok_or_else(|| {
                format!(
                    "Workflow '{}' not found as file or in library ({}).",
                    workflow_ref,
                    crate::paths::workflows_dir().display()
                )
            })?;
        fs::read_to_string(&found.path)
            .map_err(|e| format!("Failed to read saved workflow '{}': {e}", found.path))?
    };

    serde_json::from_str::<WorkflowGraph>(&raw)
        .map_err(|e| format!("Invalid .loors.json workflow format: {e}"))
}

/// Validates a workflow graph (and its embedded trigger node if present) without executing it.
pub fn validate_workflow_headless(
    workflow_ref: &str,
    require_trigger: bool,
) -> Result<Value, String> {
    let graph = load_workflow_graph(workflow_ref)?;
    validate_workflow_graph(&graph)?;
    missing_required_settings(&graph)?;

    let has_trigger = graph.nodes.iter().any(|n| n.data.kind == NodeKind::Trigger);
    let trigger_info = if has_trigger {
        let parsed = parse_trigger_config(&graph)?;
        Some(json!({
            "type": parsed.spec.kind_name(),
            "detail": parsed.spec.describe(),
            "concurrency": parsed.concurrency,
            "maxConcurrent": parsed.max_concurrent,
            "bindEndpoint": parsed.spec.bind_endpoint().map(|(h, p)| format!("{h}:{p}")),
        }))
    } else if require_trigger {
        return Err(format!(
            "Workflow '{}' has no 'trigger' node required for service mode",
            graph.name
        ));
    } else {
        None
    };

    let mut warnings = Vec::new();
    for node in &graph.nodes {
        if node.data.kind == NodeKind::LocalModel {
            let model_path = node
                .data
                .config
                .get("modelPath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if model_path.is_empty() {
                warnings.push(format!("Node '{}' has an empty modelPath", node.id));
            } else if !inference::cloud::is_cloud_model(model_path)
                && !Path::new(model_path).is_file()
            {
                warnings.push(format!(
                    "Local model file not found on this host: {model_path}"
                ));
            }
        } else if node.data.kind == NodeKind::HumanGate {
            warnings.push(format!(
                "Node '{}' is a human_gate; headless runs use --on-human-gate (default: fail)",
                node.id
            ));
        } else if node.data.kind == NodeKind::Verifier {
            let setting = |key: &str| {
                node.data
                    .config
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let runner = setting("runner");
            if setting("phase") != "baseline"
                && matches!(runner.as_str(), "" | "command" | "rerun")
                && setting("command").is_empty()
            {
                warnings.push(format!(
                    "Node '{}' is a verifier with no command to run",
                    node.id
                ));
            }
        }
    }

    Ok(json!({
        "ok": true,
        "workflow": graph.name,
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "usesLocalModel": graph_uses_local_model(&graph),
        "trigger": trigger_info,
        "warnings": warnings,
    }))
}

/// Runs a single Loors workflow headless from CLI and returns a standard process exit code:
/// 0 = Completed, 1 = Failed/Error, 2 = Budget/Timeout exhausted, 130 = Interrupted (SIGINT/SIGTERM).
/// Waits until the run history writer has committed everything queued so far.
/// Call it before the process exits so the last events of a run are not lost.
pub fn flush_run_history() {
    if let Some(store) = crate::runstore::global() {
        store.flush();
    }
}

/// `loors test`: runs every case of a suite with effects answered by fixtures and prints the
/// verdicts. Returns 0 when all pass, 1 otherwise. `only` keeps the cases whose name contains it.
pub async fn run_test_suite(suite_path: &str, junit_path: Option<&str>, only: Option<&str>) -> i32 {
    use crate::engine::suite;
    let path = std::path::Path::new(suite_path);
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {suite_path}: {e}"))
        .and_then(|raw| suite::parse_suite(&raw));
    let parsed = match parsed {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let base = path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let load = |reference: &str| load_workflow_graph(reference);
    let prepare = |graph: &mut WorkflowGraph, workspace: Option<&str>, prompt: Option<&str>| {
        apply_workflow_overrides(graph, workspace, prompt, None, None, None);
    };
    let mut results = Vec::new();
    for case in parsed
        .cases
        .iter()
        .filter(|c| only.is_none_or(|o| c.name.contains(o)))
    {
        let result = suite::run_case(&parsed, case, &base, &load, &prepare).await;
        if result.failures.is_empty() {
            println!(
                "PASS  {} ({} ms, {} calls)",
                result.name, result.millis, result.calls
            );
        } else {
            println!(
                "FAIL  {} ({} ms, {} calls)",
                result.name, result.millis, result.calls
            );
            for failure in &result.failures {
                println!("      - {failure}");
            }
        }
        results.push(result);
    }
    if results.is_empty() {
        eprintln!("error: no case matches the filter");
        return 1;
    }
    let failed = results.iter().filter(|r| !r.failures.is_empty()).count();
    println!(
        "{} case(s), {} passed, {failed} failed",
        results.len(),
        results.len() - failed
    );
    if let Some(out) = junit_path {
        let name = if parsed.name.is_empty() {
            suite_path
        } else {
            parsed.name.as_str()
        };
        if let Err(err) = std::fs::write(out, suite::junit(name, &results)) {
            eprintln!("error: cannot write {out}: {err}");
            return 1;
        }
    }
    i32::from(failed > 0)
}

/// `loors eval`: runs a workflow for real, several times per task and model, and reports pass
/// rate, pass@k, cost and time. Returns 1 for a bad spec or when the overall pass rate is below
/// `min_pass_rate` (so a CI job can gate on it), 0 otherwise.
pub async fn run_eval(spec_path: &str, out_path: Option<&str>, min_pass_rate: Option<f64>) -> i32 {
    use crate::engine::eval;
    let path = std::path::Path::new(spec_path);
    let spec = match std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {spec_path}: {e}"))
        .and_then(|raw| eval::parse_spec(&raw))
    {
        Ok(spec) => spec,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let base = path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let load = |reference: &str| load_workflow_graph(reference);
    let prepare = |graph: &mut WorkflowGraph,
                   workspace: Option<&str>,
                   prompt: Option<&str>,
                   model: Option<&str>| {
        apply_workflow_overrides(graph, workspace, prompt, model, None, None);
    };
    let progress = |record: &eval::RunRecord| {
        let model = if record.model.is_empty() {
            String::new()
        } else {
            format!("{} / ", record.model)
        };
        println!(
            "{}  {model}{} ({} ms)",
            if record.passed { "PASS" } else { "FAIL" },
            record.task,
            record.millis
        );
    };
    let records = match eval::run(&spec, &base, &load, &prepare, &progress).await {
        Ok(records) => records,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    flush_run_history();
    let cells = eval::summarise(&records);
    println!(
        "
{}",
        eval::report_text(&cells)
    );
    let report = eval::report_json(&spec, &cells);
    if let Some(out) = out_path {
        if let Err(err) = std::fs::write(
            out,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        ) {
            eprintln!("error: cannot write {out}: {err}");
            return 1;
        }
    }
    let rate = report["passRate"].as_f64().unwrap_or(0.0);
    println!("{} run(s), pass rate {:.0}%", report["runs"], rate * 100.0);
    match min_pass_rate {
        Some(min) if rate < min => {
            eprintln!(
                "error: pass rate {:.2} is below the required {min:.2}",
                rate
            );
            1
        }
        _ => 0,
    }
}

/// `loors dry-run`: walks a workflow with nothing executed (every effectful node answers with
/// an empty result or the given mocks) and prints what it would have done.
pub async fn run_dry_run(workflow_ref: &str, prompt: Option<&str>, workspace: Option<&str>) -> i32 {
    use crate::engine::{effects, suite};
    let mut graph = match load_workflow_graph(workflow_ref) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    apply_workflow_overrides(&mut graph, workspace, prompt, None, None, None);
    if let Err(err) = validate_workflow_graph(&graph) {
        eprintln!("error: {err}");
        return 1;
    }
    let policy = effects::EffectPolicy::new(effects::Mode::DryRun, &serde_json::Map::new());
    let seen = suite::observe(graph, &policy, std::time::Duration::from_secs(60)).await;
    println!("{}", suite::describe_calls(&seen.calls));
    println!(
        "-- dry run: {} call(s) rehearsed, nothing was executed; ended: {}",
        seen.calls.len(),
        seen.summary
    );
    match seen.outcome {
        Some(RunOutcomeKind::Completed) => 0,
        Some(RunOutcomeKind::Cancelled) => 130,
        Some(RunOutcomeKind::Exhausted) => 2,
        Some(RunOutcomeKind::Failed) | None => 1,
    }
}

pub async fn run_workflow_headless(opts: HeadlessRunOptions) -> i32 {
    let mut graph = match load_workflow_graph(&opts.workflow_ref) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    apply_workflow_overrides(
        &mut graph,
        opts.workspace.as_deref(),
        opts.prompt.as_deref(),
        opts.model.as_deref(),
        opts.timeout_secs,
        opts.max_llm_calls,
    );

    if let Err(err) = validate_workflow_graph(&graph) {
        eprintln!("error: {err}");
        return 1;
    }

    let engine = Arc::new(EngineManager::default());
    let engine_cb = engine.clone();
    let usage_before = inference::inference_usage_snapshot();
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<(RunOutcomeKind, String)>();
    let last_output = Arc::new(std::sync::Mutex::new(String::new()));
    let last_output_cb = last_output.clone();
    let human_gate_failed = Arc::new(AtomicBool::new(false));
    let human_gate_failed_cb = human_gate_failed.clone();
    let on_human_gate = opts.on_human_gate;
    let jsonl = opts.jsonl;
    let quiet = opts.quiet;

    if !jsonl && !quiet {
        eprintln!(
            "[loors] Starting workflow '{}' ({} nodes, backend={:?})",
            graph.name,
            graph.nodes.len(),
            opts.backend
        );
    }

    let start_res = engine.start_run(graph, opts.backend, move |ev| {
        if jsonl {
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
        }
        match &ev {
            EngineEvent::NodeLog {
                node_title,
                stream,
                text,
                ..
            } => {
                if !jsonl && !quiet {
                    eprintln!("[{node_title}][{stream:?}] {text}");
                }
            }
            EngineEvent::NodeResult {
                value_preview: Some(preview),
                ..
            } => {
                if !preview.trim().is_empty() {
                    if let Ok(mut guard) = last_output_cb.lock() {
                        *guard = preview.clone();
                    }
                }
            }
            EngineEvent::NodeStatus {
                node_id, status, ..
            } => {
                if !jsonl && !quiet {
                    eprintln!("[node:{node_id}] {status:?}");
                }
            }
            EngineEvent::HumanGateWaiting {
                node_title,
                external_channels,
                ..
            } if !external_channels.is_empty() => {
                if !jsonl && !quiet {
                    eprintln!(
                        "[loors] Human gate '{node_title}' waiting for a reply via {}",
                        external_channels.join(", ")
                    );
                }
            }
            EngineEvent::HumanGateWaiting {
                request_id,
                node_title,
                ..
            } => answer_human_gate(
                on_human_gate,
                &engine_cb,
                request_id,
                node_title,
                &human_gate_failed_cb,
                jsonl,
                quiet,
            ),
            EngineEvent::RunFinished {
                outcome, summary, ..
            } => {
                let _ = done_tx.send((outcome.clone(), summary.clone()));
            }
            _ => {}
        }
    });

    if let Err(err) = start_res {
        eprintln!("error: failed to start workflow: {err}");
        return 1;
    }

    let exit_code = tokio::select! {
        res = done_rx.recv() => {
            if human_gate_failed.load(Ordering::SeqCst) {
                1
            } else {
                exit_code_for(res, &last_output, opts.output_file.as_deref(), jsonl)
            }
        }
        _ = shutdown_signal() => {
            if !jsonl {
                eprintln!("\n[loors] Shutdown signal received — stopping workflow and cleaning up...");
            }
            let _ = engine.stop_run();
            let _ = tokio::time::timeout(Duration::from_secs(5), done_rx.recv()).await;
            130
        }
    };

    let usage = inference::inference_usage_snapshot().delta(usage_before);
    print_run_usage(&usage, jsonl, quiet);

    engine.llama.shutdown().await;
    shutdown_browser().await;
    exit_code
}

/// Answers a human gate according to `--on-human-gate`.
fn answer_human_gate(
    policy: HumanGatePolicy,
    engine: &EngineManager,
    request_id: &str,
    node_title: &str,
    failed: &AtomicBool,
    jsonl: bool,
    quiet: bool,
) {
    match policy {
        HumanGatePolicy::Fail => {
            failed.store(true, Ordering::SeqCst);
            if !jsonl {
                eprintln!(
                "[loors] Human gate '{node_title}' requires interactive approval (--on-human-gate=fail); stopping run."
            );
            }
            let _ = engine.stop_run();
        }
        HumanGatePolicy::Approve => {
            if !jsonl && !quiet {
                eprintln!("[loors] Auto-approving human gate '{node_title}'");
            }
            let _ = engine.resolve_human_gate(HumanDecision {
                request_id: request_id.to_string(),
                approved: true,
                feedback: None,
                channel: Some("policy".to_string()),
                decided_by: Some("--on-human-gate=approve".to_string()),
                data: None,
            });
        }
        HumanGatePolicy::Reject => {
            if !jsonl && !quiet {
                eprintln!("[loors] Auto-rejecting human gate '{node_title}'");
            }
            let _ = engine.resolve_human_gate(HumanDecision {
                request_id: request_id.to_string(),
                approved: false,
                feedback: Some("Rejected automatically by CLI policy".to_string()),
                channel: Some("policy".to_string()),
                decided_by: Some("--on-human-gate=reject".to_string()),
                data: None,
            });
        }
    }
}

/// The process exit code for how the run ended, writing `--output` when it completed.
fn exit_code_for(
    res: Option<(RunOutcomeKind, String)>,
    last_output: &std::sync::Mutex<String>,
    output_file: Option<&Path>,
    jsonl: bool,
) -> i32 {
    match res {
        Some((RunOutcomeKind::Completed, summary)) => {
            let final_text = last_output
                .lock()
                .ok()
                .map(|s| s.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(summary);
            let write_res: Result<(), String> = match output_file {
                Some(out_path) => {
                    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(parent).map_err(|err| {
                            format!(
                                "failed to create parent directory for '{}': {err}",
                                out_path.display()
                            )
                        })
                    } else {
                        Ok(())
                    }
                    .and_then(|()| {
                        fs::write(out_path, &final_text).map_err(|err| {
                            format!("failed to write --output '{}': {err}", out_path.display())
                        })
                    })
                }
                None => Ok(()),
            };
            if let Err(err) = write_res {
                eprintln!("error: {err}");
                1
            } else {
                if !jsonl {
                    println!("{final_text}");
                }
                0
            }
        }
        Some((RunOutcomeKind::Exhausted, summary)) => {
            if !jsonl {
                eprintln!("[loors] Exhausted: {summary}");
            }
            2
        }
        Some((RunOutcomeKind::Cancelled, summary)) => {
            if !jsonl {
                eprintln!("[loors] Cancelled: {summary}");
            }
            130
        }
        Some((RunOutcomeKind::Failed, summary)) => {
            if !jsonl {
                eprintln!("[loors] Failed: {summary}");
            }
            1
        }
        None => 1,
    }
}

/// Prints what the run cost, as a JSON line or a short summary.
fn print_run_usage(usage: &inference::InferenceUsageSnapshot, jsonl: bool, quiet: bool) {
    if jsonl {
        println!(
            "{}",
            json!({
                "type": "run_usage",
                "calls": usage.calls,
                "promptTokens": usage.prompt_tokens,
                "completionTokens": usage.completion_tokens,
                "estimatedCostUsd": usage.estimated_cost_usd(),
            })
        );
    } else if !quiet && usage.calls > 0 {
        eprintln!(
            "[loors] Usage: {} LLM call(s), {} prompt + {} completion tokens (est. ${:.4})",
            usage.calls,
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.estimated_cost_usd()
        );
    }
}
