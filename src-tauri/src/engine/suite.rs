//! Test suites for workflows: `loors-cli test suite.json`.
//!
//! A suite names a workflow and lists cases. Each case runs the workflow with every
//! effectful node answered by a fixture (see `engine::effects`), so it costs nothing, touches
//! nothing and gives the same answer every time, and then checks what happened.
//!
//! ```json
//! { "name": "Invoices", "workflow": "invoices.loors.json",
//!   "cases": [{
//!     "name": "rejects a bad IBAN",
//!     "prompt": "invoice 42",
//!     "mocks": { "extract": {"output": "{\"iban\":\"ES00\"}"}, "ask": {"approved": false} },
//!     "expect": { "outcome": "completed", "visited": ["validate"], "notVisited": ["write_erp"],
//!                 "effects": { "notCalled": ["write_erp"] },
//!                 "nodes": { "validate": { "contains": "iban" } } } }] }
//! ```
//!
//! `mode` is `mock` (default), `dryrun` or `record`; `cassette` names a file of fixtures (read
//! in `mock`, written in `record`) and its fixtures are overridden by the case's own `mocks`.
//! Paths are relative to the suite file.
use super::effects::{Call, EffectPolicy, Mode};
use super::executor::{execute_graph, EventEmitter, GateSlot};
use super::types::{EngineEvent, NodeStatusKind, RunOutcomeKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_SECS: u64 = 120;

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
    fn problems(&self, what: &str, actual: &str) -> Vec<String> {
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

fn clip(text: &str) -> String {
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

fn outcome_name(outcome: &RunOutcomeKind) -> &'static str {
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

fn mode_of(case: &Case) -> Result<Mode, String> {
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
    graph: WorkflowGraph,
    policy: Option<&Arc<EffectPolicy>>,
    timeout: Duration,
) -> Observed {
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
    let gate: GateSlot = Arc::new(Mutex::new(None));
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

fn read_json(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("{} is not valid JSON: {e}", path.display()))
}

type PrepareGraph<'a> = dyn Fn(&mut WorkflowGraph, Option<&str>, Option<&str>) + Sync + 'a;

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
        match read_json(path).and_then(|c| super::effects::mocks_from_cassette(&c)) {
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

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// JUnit XML that CI systems understand.
pub fn junit(suite_name: &str, results: &[CaseResult]) -> String {
    let failed = results.iter().filter(|r| !r.failures.is_empty()).count();
    let total: u128 = results.iter().map(|r| r.millis).sum();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuite name=\"{}\" tests=\"{}\" failures=\"{failed}\" time=\"{:.3}\">\n",
        xml(suite_name), results.len(), total as f64 / 1000.0
    );
    for r in results {
        out.push_str(&format!(
            "  <testcase name=\"{}\" classname=\"{}\" time=\"{:.3}\"",
            xml(&r.name),
            xml(suite_name),
            r.millis as f64 / 1000.0
        ));
        if r.failures.is_empty() {
            out.push_str("/>\n");
        } else {
            out.push_str(&format!(
                ">\n    <failure message=\"{}\">{}</failure>\n  </testcase>\n",
                xml(&clip(&r.failures[0])),
                xml(&r.failures.join("\n"))
            ));
        }
    }
    out.push_str("</testsuite>\n");
    out
}

pub fn parse_suite(raw: &str) -> Result<Suite, String> {
    let suite: Suite =
        serde_json::from_str(raw).map_err(|e| format!("the suite is not valid: {e}"))?;
    if suite.cases.is_empty() {
        return Err("the suite has no cases".into());
    }
    let mut seen = BTreeSet::new();
    for case in &suite.cases {
        if case.name.trim().is_empty() || !seen.insert(case.name.clone()) {
            return Err(format!(
                "case names must be present and unique (\"{}\")",
                case.name
            ));
        }
        mode_of(case).map_err(|e| format!("case \"{}\": {e}", case.name))?;
    }
    Ok(suite)
}

/// A summary of the calls a dry run would have made, one line each.
pub fn describe_calls(calls: &[Call]) -> String {
    calls
        .iter()
        .map(|c| {
            format!(
                "{} [{}] -> {}{}",
                c.title,
                c.kind,
                c.port,
                if c.summary.is_empty() {
                    String::new()
                } else {
                    format!(" {}", Value::Object(c.summary.clone()))
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn graph() -> WorkflowGraph {
        serde_json::from_value(json!({
            "name": "invoices",
            "nodes": [
                {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": ".", "prompt": "hi"}}},
                {"id": "extract", "data": {"kind": "agent", "title": "Extract", "config": {}}},
                {"id": "validate", "data": {"kind": "json_validator", "title": "Validate", "config": {"sourceTemplate": "{{agent_output}}", "rules": "[{\"field\":\"iban\",\"check\":\"iban\"}]"}}},
                {"id": "write_erp", "data": {"kind": "http_request", "title": "Write ERP", "config": {"url": "https://erp/{{prompt}}", "method": "POST"}}},
                {"id": "ask", "data": {"kind": "human_gate", "title": "Review", "config": {}}},
                {"id": "done", "data": {"kind": "output", "title": "Done", "config": {"label": "finished"}}}
            ],
            "edges": [
                {"id": "1", "source": "in", "target": "extract"},
                {"id": "2", "source": "extract", "target": "validate"},
                {"id": "3", "source": "validate", "sourceHandle": "valid", "target": "write_erp"},
                {"id": "4", "source": "validate", "sourceHandle": "invalid", "target": "ask"},
                {"id": "5", "source": "write_erp", "sourceHandle": "ok", "target": "done"},
                {"id": "6", "source": "ask", "sourceHandle": "approved", "target": "write_erp"},
                {"id": "7", "source": "ask", "sourceHandle": "rejected", "target": "done"}
            ]
        }))
        .unwrap()
    }

    async fn run(mode: Mode, mocks: Value) -> (Observed, WorkflowGraph) {
        let g = graph();
        let policy = EffectPolicy::new(mode, mocks.as_object().unwrap());
        (
            observe(g.clone(), &policy, Duration::from_secs(20)).await,
            g,
        )
    }

    #[tokio::test]
    async fn a_good_invoice_goes_straight_to_the_erp_and_the_expectations_say_so() {
        let (seen, g) = run(
            Mode::Mock,
            json!({
                "extract": {"output": "{\"iban\":\"ES9121000418450200051332\"}"},
                "write_erp": {"output": "{\"id\":7}", "status": 201}
            }),
        )
        .await;
        assert!(
            matches!(seen.outcome, Some(RunOutcomeKind::Completed)),
            "{:?} {}",
            seen.outcome,
            seen.summary
        );
        let expect: Expect = serde_json::from_value(json!({
            "outcome": "completed", "visited": ["Validate", "write_erp"], "notVisited": ["ask"],
            "effects": {"called": ["write_erp"], "notCalled": ["ask"]}, "output": {"contains": "finished"},
            "nodes": {"Extract": {"contains": "ES91"}}, "maxIterations": 5
        })).unwrap();
        assert_eq!(check(&expect, &seen, &g), Vec::<String>::new());
        assert_eq!(
            seen.calls[1].summary["url"],
            json!("https://erp/hi"),
            "the journal shows what would have been sent"
        );
    }

    #[tokio::test]
    async fn a_bad_iban_is_sent_to_a_person_and_a_rejection_never_reaches_the_erp() {
        let (seen, g) = run(
            Mode::Mock,
            json!({
                "extract": {"output": "{\"iban\":\"ES0000000000000000000000\"}"},
                "ask": {"approved": false, "feedback": "wrong"}
            }),
        )
        .await;
        let expect: Expect = serde_json::from_value(json!({"visited": ["ask"], "notVisited": ["write_erp"], "effects": {"notCalled": ["write_erp"]}})).unwrap();
        assert_eq!(
            check(&expect, &seen, &g),
            Vec::<String>::new(),
            "{}",
            seen.summary
        );
        // The same run fails the opposite expectations, with messages that say why.
        let wrong: Expect = serde_json::from_value(json!({"outcome": "failed", "visited": ["write_erp"], "effects": {"called": ["write_erp"]}, "nodes": {"Extract": {"equals": "x"}}, "output": {"matches": "^nope"}, "maxIterations": 0, "notVisited": ["ghost"]})).unwrap();
        let problems = check(&wrong, &seen, &g);
        assert_eq!(problems.len(), 7, "{problems:#?}");
        assert!(problems
            .iter()
            .any(|p| p.contains("outcome: expected failed, got completed")));
        assert!(problems.iter().any(|p| p.contains("'write_erp' never ran")));
        assert!(problems
            .iter()
            .any(|p| p.contains("no node called 'ghost'")));
    }

    #[tokio::test]
    async fn a_missing_mock_fails_the_run_instead_of_touching_the_world_and_dry_run_rehearses() {
        let (seen, _) = run(Mode::Mock, json!({})).await;
        assert!(matches!(seen.outcome, Some(RunOutcomeKind::Failed)));
        assert!(
            seen.summary.contains("No mock for node 'Extract'"),
            "{}",
            seen.summary
        );
        // Dry run: nothing is mocked, the agent answers nothing, validation fails and the gate approves.
        let (seen, _) = run(Mode::DryRun, json!({})).await;
        let titles: Vec<&str> = seen.calls.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles.first(), Some(&"Extract"));
        assert!(describe_calls(&seen.calls).contains("Extract [agent] -> exec"));
    }

    #[tokio::test]
    async fn dry_run_leaves_memory_and_document_outputs_unchanged_in_a_temporary_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("existing.txt"), b"keep this original").unwrap();
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "dry-run-files",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{"workspace":workspace.path(),"prompt":"rehearse"}}},
                {"id":"write","data":{"kind":"memory_file","title":"Write Memory","config":{"mode":"write","filePath":"existing.txt","template":"replace"}}},
                {"id":"append","data":{"kind":"memory_file","title":"Append Memory","config":{"mode":"append","filePath":"existing.txt","template":"duplicate"}}},
                {"id":"pages","data":{"kind":"read_document","title":"Render","config":{"renderPages":true,"path":"missing.pdf"}}},
                {"id":"csv","data":{"kind":"create_csv","title":"Create CSV","config":{"path":"out.csv"}}},
                {"id":"done","data":{"kind":"output","title":"Done","config":{}}}
            ],
            "edges": [
                {"id":"e1","source":"input","target":"write"},
                {"id":"e2","source":"write","target":"append"},
                {"id":"render","source":"append","target":"pages"},
                {"id":"e3","source":"pages","target":"csv"},
                {"id":"e4","source":"csv","target":"done"}
            ]
        })).unwrap();
        let policy = EffectPolicy::new(Mode::DryRun, &Map::new());
        let seen = observe(graph, &policy, Duration::from_secs(5)).await;
        assert!(
            matches!(seen.outcome, Some(RunOutcomeKind::Completed)),
            "{}",
            seen.summary
        );
        assert_eq!(
            std::fs::read(workspace.path().join("existing.txt")).unwrap(),
            b"keep this original"
        );
        assert!(!workspace.path().join("out.csv").exists());
        let calls: Vec<&str> = seen
            .calls
            .iter()
            .map(|call| call.node_id.as_str())
            .collect();
        assert_eq!(calls, ["write", "append", "pages", "csv"]);
    }

    #[test]
    fn suites_are_checked_before_anything_runs_and_report_as_junit() {
        assert!(parse_suite("{}").is_err());
        assert!(parse_suite(r#"{"workflow":"w","cases":[]}"#)
            .unwrap_err()
            .contains("no cases"));
        assert!(
            parse_suite(r#"{"workflow":"w","cases":[{"name":"a"},{"name":"a"}]}"#)
                .unwrap_err()
                .contains("unique")
        );
        assert!(
            parse_suite(r#"{"workflow":"w","cases":[{"name":"a","mode":"live"}]}"#)
                .unwrap_err()
                .contains("unknown mode")
        );
        assert!(parse_suite(r#"{"workflow":"w","cases":[{"name":"a","mode":"record"}]}"#).is_ok());
        let xml = junit(
            "S & <T>",
            &[
                CaseResult {
                    name: "ok".into(),
                    failures: vec![],
                    millis: 1500,
                    calls: 0,
                },
                CaseResult {
                    name: "bad \"one\"".into(),
                    failures: vec!["outcome: x < y".into(), "second".into()],
                    millis: 20,
                    calls: 2,
                },
            ],
        );
        assert!(
            xml.contains(r#"tests="2" failures="1" time="1.520""#)
                && xml.contains("S &amp; &lt;T&gt;"),
            "{xml}"
        );
        assert!(xml.contains(r#"<testcase name="ok" classname="S &amp; &lt;T&gt;" time="1.500"/>"#));
        assert!(xml.contains("bad &quot;one&quot;") && xml.contains("outcome: x &lt; y\nsecond"));
    }

    #[test]
    fn text_expectations_fail_when_node_output_was_truncated() {
        let graph = graph();
        let mut observed = Observed {
            outcome: Some(RunOutcomeKind::Completed),
            ..Observed::default()
        };
        observed.truncated_outputs.insert("extract".into());
        observed.outputs.insert("extract".into(), "prefix".into());
        let expect: Expect =
            serde_json::from_value(json!({"nodes":{"Extract":{"notContains":"secret"}}})).unwrap();
        let failures = check(&expect, &observed, &graph);
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("output was truncated"));
    }

    #[tokio::test]
    async fn cases_run_from_a_suite_file_with_a_cassette_recorded_then_replayed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("wf.json"),
            serde_json::to_string(&graph()).unwrap(),
        )
        .unwrap();
        let cassette = dir.path().join("c.json");
        std::fs::write(&cassette, json!({"version": 1, "nodes": {"extract": [{"output": "{\"iban\":\"ES9121000418450200051332\"}"}], "write_erp": [{"output": "ok"}]}}).to_string()).unwrap();
        let suite = parse_suite(&json!({
            "name": "s", "workflow": "wf.json",
            "cases": [
                {"name": "replays the cassette", "cassette": "c.json", "expect": {"visited": ["write_erp"]}},
                {"name": "a mock beats the cassette", "cassette": "c.json", "mocks": {"extract": {"output": "{\"iban\":\"bad\"}"}, "ask": {"approved": false}}, "expect": {"visited": ["ask"], "notVisited": ["write_erp"]}},
                {"name": "fails when it should", "cassette": "c.json", "expect": {"outcome": "failed"}},
                {"name": "no cassette file", "cassette": "missing.json"}
            ]
        }).to_string()).unwrap();
        let load = |reference: &str| -> Result<WorkflowGraph, String> {
            serde_json::from_str(&std::fs::read_to_string(reference).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        };
        let prepare = |_: &mut WorkflowGraph, _: Option<&str>, _: Option<&str>| {};
        let mut verdicts = Vec::new();
        for case in &suite.cases {
            verdicts.push(run_case(&suite, case, dir.path(), &load, &prepare).await);
        }
        let passed: Vec<bool> = verdicts.iter().map(|v| v.failures.is_empty()).collect();
        assert_eq!(passed, [true, true, false, false], "{verdicts:#?}");
        assert!(verdicts[3].failures[0].starts_with("cassette:"));
        // Recording needs a live run, which a graph without a model cannot do here; the recorder itself is tested in `effects`.
    }
    /// Parallel branches run inside the run's own task, so they must see the test policy (nothing
    /// real runs) and the run's research store. Both would be easy to lose by moving a branch to
    /// `tokio::spawn`; this keeps them honest.
    #[tokio::test]
    async fn parallel_branches_see_the_effect_policy_and_the_research_store() {
        use super::super::research_store::{campaign_dir, Kind, Store};
        let ws = tempfile::tempdir().unwrap();
        let ws_path = ws.path().to_str().unwrap().to_string();
        let store = Store::new(campaign_dir(&ws_path, "camp", "test-run"));
        store
            .upsert(
                Kind::Claim,
                "c1",
                "setup",
                json!({"text": "the shared claim"})
                    .as_object()
                    .cloned()
                    .unwrap(),
            )
            .unwrap();
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "fanout",
            "nodes": [
                {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": ws_path, "prompt": "go", "researchCampaign": "camp"}}},
                {"id": "fan", "data": {"kind": "parallel_fanout", "title": "Fan", "config": {"useWorktrees": false}}},
                {"id": "a", "data": {"kind": "shell", "title": "A", "config": {"command": "never-run-a {{research:open_claims}}"}}},
                {"id": "b", "data": {"kind": "shell", "title": "B", "config": {"command": "never-run-b"}}}
            ],
            "edges": [
                {"id": "1", "source": "in", "target": "fan"},
                {"id": "2", "source": "fan", "sourceHandle": "branch_a", "target": "a"},
                {"id": "3", "source": "fan", "sourceHandle": "branch_b", "target": "b"}
            ]
        }))
        .unwrap();
        let mocks = json!({"a": {"output": "A done"}, "b": {"output": "B done"}});
        let policy = EffectPolicy::new(Mode::Mock, mocks.as_object().unwrap());
        let observed = observe(graph, &policy, Duration::from_secs(20)).await;
        let called: BTreeSet<&str> = observed.calls.iter().map(|c| c.node_id.as_str()).collect();
        assert_eq!(
            called,
            BTreeSet::from(["a", "b"]),
            "both branches answered from fixtures: {observed:#?}"
        );
        let a = observed.calls.iter().find(|c| c.node_id == "a").unwrap();
        let command = a.summary["command"].as_str().unwrap();
        assert!(
            command.contains("the shared claim"),
            "the branch read the run's store: {command}"
        );
    }
}
