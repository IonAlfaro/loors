//! A workflow test suite: its cases, what each expects and what was observed.

use super::super::effects::{Call, EffectPolicy, Mode};
use super::super::executor::{execute_graph, EventEmitter, OpenGates};
use super::super::types::{EngineEvent, NodeStatusKind, RunOutcomeKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) const DEFAULT_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Suite {
    #[serde(default)]
    pub name: String,
    pub workflow: String,
    #[serde(default)]
    pub workspace: Option<String>,
    pub cases: Vec<Case>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Case {
    pub name: String,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub mocks: Map<String, Value>,
    #[serde(default)]
    pub cassette: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub expect: Expect,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Expect {
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub visited: Vec<String>,
    #[serde(default)]
    pub not_visited: Vec<String>,
    #[serde(default)]
    pub effects: EffectExpect,
    #[serde(default)]
    pub output: Option<TextCheck>,
    #[serde(default)]
    pub nodes: HashMap<String, TextCheck>,
    #[serde(default)]
    pub max_iterations: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectExpect {
    #[serde(default)]
    pub called: Vec<String>,
    #[serde(default)]
    pub not_called: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextCheck {
    #[serde(default)]
    pub contains: Option<String>,
    #[serde(default)]
    pub not_contains: Option<String>,
    #[serde(default)]
    pub equals: Option<String>,
    #[serde(default)]
    pub matches: Option<String>,
}

impl TextCheck {
    pub(super) fn problems(&self, what: &str, actual: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(w) = &self.equals {
            if actual.trim() != w.trim() {
                out.push(format!(
                    "{what}: expected exactly \"{}\", got \"{}\"",
                    clip(w),
                    clip(actual)
                ));
            }
        }
        if let Some(w) = &self.contains {
            if !actual.contains(w.as_str()) {
                out.push(format!(
                    "{what}: expected to contain \"{}\", got \"{}\"",
                    clip(w),
                    clip(actual)
                ));
            }
        }
        if let Some(w) = &self.not_contains {
            if actual.contains(w.as_str()) {
                out.push(format!("{what}: expected not to contain \"{}\"", clip(w)));
            }
        }
        if let Some(pattern) = &self.matches {
            match regex::RegexBuilder::new(pattern)
                .size_limit(1 << 20)
                .build()
            {
                Ok(re) if !re.is_match(actual) => out.push(format!(
                    "{what}: expected to match /{pattern}/, got \"{}\"",
                    clip(actual)
                )),
                Err(_) => out.push(format!(
                    "{what}: /{pattern}/ is not a valid regular expression"
                )),
                _ => {}
            }
        }
        out
    }
}

pub(super) fn clip(text: &str) -> String {
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > 160 {
        format!("{}…", one_line.chars().take(160).collect::<String>())
    } else {
        one_line
    }
}

#[derive(Debug, Default)]
pub struct Observed {
    pub outcome: Option<RunOutcomeKind>,
    pub summary: String,
    pub iterations: u32,
    pub visited: BTreeSet<String>,
    /// Last preview a node produced, by node id.
    pub outputs: HashMap<String, String>,
    pub truncated_outputs: BTreeSet<String>,
    pub calls: Vec<Call>,
}

pub(super) fn outcome_name(outcome: &RunOutcomeKind) -> &'static str {
    match outcome {
        RunOutcomeKind::Completed => "completed",
        RunOutcomeKind::Exhausted => "exhausted",
        RunOutcomeKind::Failed => "failed",
        RunOutcomeKind::Cancelled => "cancelled",
    }
}

/// What is wrong with `observed` given `expect`; empty when the case passes.
pub fn check(expect: &Expect, observed: &Observed, graph: &WorkflowGraph) -> Vec<String> {
    let id_of = |name: &str| {
        graph
            .nodes
            .iter()
            .find(|n| n.id == name || n.data.title == name)
            .map(|n| n.id.clone())
    };
    let mut out = Vec::new();
    let actual = observed
        .outcome
        .as_ref()
        .map_or("did not finish", outcome_name);
    let wanted = expect.outcome.as_deref().unwrap_or("completed");
    if !wanted.eq_ignore_ascii_case(actual) {
        out.push(format!(
            "outcome: expected {wanted}, got {actual} ({})",
            clip(&observed.summary)
        ));
    }
    for name in &expect.visited {
        match id_of(name) {
            None => out.push(format!("visited: there is no node called '{name}'")),
            Some(id) if !observed.visited.contains(&id) => {
                out.push(format!("visited: '{name}' never ran"))
            }
            _ => {}
        }
    }
    for name in &expect.not_visited {
        match id_of(name) {
            None => out.push(format!("notVisited: there is no node called '{name}'")),
            Some(id) if observed.visited.contains(&id) => {
                out.push(format!("notVisited: '{name}' ran"))
            }
            _ => {}
        }
    }
    let called = |name: &str| {
        observed
            .calls
            .iter()
            .any(|c| c.node_id == name || c.title == name)
    };
    for name in &expect.effects.called {
        if !called(name) {
            out.push(format!("effects.called: '{name}' was never called"));
        }
    }
    for name in &expect.effects.not_called {
        if called(name) {
            out.push(format!("effects.notCalled: '{name}' was called"));
        }
    }
    if let Some(check) = &expect.output {
        out.extend(check.problems("output", &observed.summary));
    }
    for (name, check) in &expect.nodes {
        match id_of(name) {
            None => out.push(format!("nodes: there is no node called '{name}'")),
            Some(id) if observed.truncated_outputs.contains(&id) => out.push(format!(
                "node '{name}': output was truncated, so its text expectation cannot be verified"
            )),
            Some(id) => out.extend(check.problems(
                &format!("node '{name}'"),
                observed.outputs.get(&id).map_or("", String::as_str),
            )),
        }
    }
    if let Some(max) = expect.max_iterations {
        if observed.iterations > max {
            out.push(format!(
                "maxIterations: took {} iterations, at most {max} allowed",
                observed.iterations
            ));
        }
    }
    out
}

pub(super) fn mode_of(case: &Case) -> Result<Mode, String> {
    match case
        .mode
        .as_deref()
        .unwrap_or("mock")
        .to_ascii_lowercase()
        .as_str()
    {
        "mock" | "replay" => Ok(Mode::Mock),
        "dryrun" | "dry-run" | "dry_run" => Ok(Mode::DryRun),
        "record" => Ok(Mode::Record),
        other => Err(format!("unknown mode '{other}' (mock, dryrun, record)")),
    }
}

/// Runs the graph once under a policy and reports what happened.
pub async fn observe(
    graph: WorkflowGraph,
    policy: &Arc<EffectPolicy>,
    timeout: Duration,
) -> Observed {
    observe_run("test-run", graph, Some(policy), timeout).await
}

/// Like [`observe`], with a run id of the caller's choosing and, without a policy, for real:
/// every node does its work. `eval` uses this, and reads the run's cost under `run_id`.
pub async fn observe_run(
    run_id: &str,
    mut graph: WorkflowGraph,
    policy: Option<&Arc<EffectPolicy>>,
    timeout: Duration,
) -> Observed {
    for node in &mut graph.nodes {
        node.data.config.remove("miniAppOutput");
    }
    let seen = Arc::new(Mutex::new(Observed::default()));
    let sink = seen.clone();
    let emit: EventEmitter = Arc::new(move |event| {
        let Ok(mut seen) = sink.lock() else { return };
        match event {
            EngineEvent::NodeStatus {
                node_id,
                status: NodeStatusKind::Running,
                ..
            } => {
                seen.visited.insert(node_id);
            }
            EngineEvent::NodeResult {
                node_id,
                value_preview: Some(preview),
                value_truncated,
                ..
            } => {
                seen.visited.insert(node_id.clone());
                seen.outputs.insert(node_id.clone(), preview);
                if value_truncated {
                    seen.truncated_outputs.insert(node_id);
                }
            }
            EngineEvent::NodeResult {
                node_id,
                value_truncated: true,
                ..
            } => {
                seen.visited.insert(node_id.clone());
                seen.truncated_outputs.insert(node_id);
            }
            EngineEvent::NodeResult { node_id, .. } => {
                seen.visited.insert(node_id);
            }
            EngineEvent::RunFinished {
                outcome,
                total_iterations,
                summary,
                ..
            } => {
                seen.outcome = Some(outcome);
                seen.iterations = total_iterations;
                seen.summary = summary;
            }
            _ => {}
        }
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let gate = OpenGates::default();
    let started = execute_graph(
        run_id.into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        gate,
        cancel.clone(),
        emit,
    );
    let run: std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> =
        match policy {
            Some(policy) => Box::pin(policy.scope(started)),
            None => Box::pin(started),
        };
    // On a task of its own: the engine's futures are large and the main thread's stack is small.
    let mut task = tokio::spawn(run);
    if tokio::time::timeout(timeout, &mut task).await.is_err() {
        cancel.store(true, Ordering::SeqCst);
        task.abort();
        if let Ok(mut s) = seen.lock() {
            s.summary = format!("timed out after {}s", timeout.as_secs());
        }
    }
    let mut observed = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    observed.calls = policy.map(|p| p.calls()).unwrap_or_default();
    observed
}

#[derive(Debug)]
pub struct CaseResult {
    pub name: String,
    pub failures: Vec<String>,
    pub millis: u128,
    pub calls: usize,
}

pub(super) fn read_json(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("{} is not valid JSON: {e}", path.display()))
}

pub(super) type PrepareGraph<'a> =
    dyn Fn(&mut WorkflowGraph, Option<&str>, Option<&str>) + Sync + 'a;

/// Runs one case. `base` is the suite file's folder.
pub async fn run_case(
    suite: &Suite,
    case: &Case,
    base: &Path,
    load: &(dyn Fn(&str) -> Result<WorkflowGraph, String> + Sync),
    prepare: &PrepareGraph<'_>,
) -> CaseResult {
    let started = Instant::now();
    let fail = |failures: Vec<String>, calls: usize| CaseResult {
        name: case.name.clone(),
        failures,
        millis: started.elapsed().as_millis(),
        calls,
    };
    let mode = match mode_of(case) {
        Ok(m) => m,
        Err(e) => return fail(vec![e], 0),
    };
    let workflow_path = base.join(&suite.workflow);
    let reference = if workflow_path.is_file() {
        workflow_path.to_string_lossy().into_owned()
    } else {
        suite.workflow.clone()
    };
    let mut graph = match load(&reference) {
        Ok(g) => g,
        Err(e) => return fail(vec![format!("cannot load the workflow: {e}")], 0),
    };
    let workspace = suite
        .workspace
        .as_ref()
        .map(|w| base.join(w).to_string_lossy().into_owned());
    prepare(&mut graph, workspace.as_deref(), case.prompt.as_deref());
    let cassette_path: Option<PathBuf> = case.cassette.as_ref().map(|c| base.join(c));
    let mut mocks = Map::new();
    if let (Some(path), true) = (&cassette_path, mode != Mode::Record) {
        match read_json(path).and_then(|c| super::super::effects::mocks_from_cassette(&c)) {
            Ok(m) => mocks = m,
            Err(e) => return fail(vec![format!("cassette: {e}")], 0),
        }
    }
    mocks.extend(case.mocks.clone());
    let policy = EffectPolicy::new(mode, &mocks);
    let timeout = Duration::from_secs(case.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).max(1));
    let observed = observe(graph.clone(), &policy, timeout).await;
    let mut failures = check(&case.expect, &observed, &graph);
    if let (Mode::Record, Some(path)) = (mode, &cassette_path) {
        let body = serde_json::to_string_pretty(&policy.cassette()).unwrap_or_default();
        if let Err(e) = std::fs::write(path, body) {
            failures.push(format!("cannot write the cassette {}: {e}", path.display()));
        }
    }
    fail(failures, observed.calls.len())
}
