//! `loors-cli eval`: measures how well a workflow does its job, for real.
//!
//! Where `loors-cli test` answers every model call with a fixture to check the wiring, an eval
//! runs the workflow live, several times for every task and model, and reports how often it
//! succeeded (pass rate and pass@k), what it cost and how long it took. That is how you compare
//! two models or two versions of a workflow: one run says little, a dozen say something.
//!
//! ```json
//! { "name": "Prime search", "workflow": "research.loors.json",
//!   "workspace": "fixture", "repetitions": 5, "models": ["gpt-x", "local.gguf"],
//!   "tasks": [{ "name": "find 12 primes", "prompt": "Find 12 primes above 1000",
//!               "expect": { "outcome": "completed", "output": { "contains": "1009" } } }] }
//! ```
//!
//! Each run gets its own copy of the `workspace` folder (so runs cannot disturb each other or the
//! fixture), is judged with the same `expect` checks as a test case and is counted as a pass only
//! if all of them hold. Paths are relative to the spec file.
use super::suite::{self, Expect};
use super::types::WorkflowGraph;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_REPETITIONS: usize = 50;
const DEFAULT_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    #[serde(default)]
    pub name: String,
    pub workflow: String,
    /// A folder copied for every run (the starting state of the project).
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default = "one")]
    pub repetitions: usize,
    /// Models to compare (a cloud model name or a local file). Empty: the workflow's own.
    #[serde(default)]
    pub models: Vec<String>,
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

fn one() -> usize {
    1
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub name: String,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub expect: Expect,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

pub fn parse_spec(raw: &str) -> Result<Spec, String> {
    let spec: Spec =
        serde_json::from_str(raw).map_err(|e| format!("the eval is not valid: {e}"))?;
    if spec.tasks.is_empty() {
        return Err("the eval has no tasks".into());
    }
    if spec.repetitions == 0 || spec.repetitions > MAX_REPETITIONS {
        return Err(format!(
            "repetitions must be between 1 and {MAX_REPETITIONS}"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for task in &spec.tasks {
        if task.name.trim().is_empty() || !seen.insert(task.name.clone()) {
            return Err(format!(
                "task names must be present and unique (\"{}\")",
                task.name
            ));
        }
    }
    Ok(spec)
}

/// One run of one task by one model.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub model: String,
    pub task: String,
    pub passed: bool,
    pub failures: Vec<String>,
    pub millis: u128,
    /// `None` when the run history is not available to read the cost from.
    pub cost_usd: Option<f64>,
    pub tokens: u64,
}

/// The chance that at least one of `k` runs drawn from `n` runs, `c` of which passed, passes
/// (the unbiased pass@k estimator). With `c = n` it is 1, with `c = 0` it is 0.
pub fn pass_at_k(n: usize, c: usize, k: usize) -> f64 {
    if k == 0 || n == 0 || k > n {
        return f64::NAN;
    }
    if n - c < k {
        return 1.0;
    }
    1.0 - ((n - c + 1)..=n)
        .map(|i| 1.0 - k as f64 / i as f64)
        .product::<f64>()
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub model: String,
    pub task: String,
    pub runs: usize,
    pub passes: usize,
    pub avg_secs: f64,
    pub cost_usd: Option<f64>,
    pub tokens: u64,
    pub failures: Vec<String>,
}

impl Cell {
    pub fn pass_rate(&self) -> f64 {
        if self.runs == 0 {
            0.0
        } else {
            self.passes as f64 / self.runs as f64
        }
    }
}

/// Groups runs by model and task, keeping the order they first appear in.
pub fn summarise(records: &[RunRecord]) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::new();
    for record in records {
        let index = match cells
            .iter()
            .position(|c| c.model == record.model && c.task == record.task)
        {
            Some(i) => i,
            None => {
                cells.push(Cell {
                    model: record.model.clone(),
                    task: record.task.clone(),
                    runs: 0,
                    passes: 0,
                    avg_secs: 0.0,
                    cost_usd: Some(0.0),
                    tokens: 0,
                    failures: Vec::new(),
                });
                cells.len() - 1
            }
        };
        let cell = &mut cells[index];
        cell.avg_secs = (cell.avg_secs * cell.runs as f64 + record.millis as f64 / 1000.0)
            / (cell.runs + 1) as f64;
        cell.runs += 1;
        cell.passes += usize::from(record.passed);
        cell.tokens += record.tokens;
        cell.cost_usd = match (cell.cost_usd, record.cost_usd) {
            (Some(total), Some(cost)) => Some(total + cost),
            _ => None,
        };
        if let Some(first) = record.failures.first() {
            if cell.failures.len() < 3 && !cell.failures.contains(first) {
                cell.failures.push(first.clone());
            }
        }
    }
    cells
}

/// The ks worth reporting for `n` runs: 1, and `n` when it is more than 1.
fn ks(n: usize) -> Vec<usize> {
    if n > 1 {
        vec![1, n]
    } else {
        vec![1]
    }
}

pub fn report_json(spec: &Spec, cells: &[Cell]) -> Value {
    let rows: Vec<Value> = cells
        .iter()
        .map(|c| {
            let at: serde_json::Map<String, Value> = ks(c.runs).into_iter().map(|k| (format!("pass@{k}"), json!(pass_at_k(c.runs, c.passes, k)))).collect();
            json!({
                "model": c.model, "task": c.task, "runs": c.runs, "passes": c.passes, "passRate": c.pass_rate(),
                "passAtK": at, "avgSeconds": c.avg_secs, "costUsd": c.cost_usd, "tokens": c.tokens, "sampleFailures": c.failures,
            })
        })
        .collect();
    let (runs, passes): (usize, usize) = cells
        .iter()
        .fold((0, 0), |(r, p), c| (r + c.runs, p + c.passes));
    json!({
        "name": spec.name, "workflow": spec.workflow, "repetitions": spec.repetitions,
        "runs": runs, "passes": passes, "passRate": if runs == 0 { 0.0 } else { passes as f64 / runs as f64 },
        "costUsd": cells.iter().try_fold(0.0, |t, c| c.cost_usd.map(|x| t + x)),
        "results": rows,
    })
}

/// A table for the terminal.
pub fn report_text(cells: &[Cell]) -> String {
    let mut out = String::from("model | task | passed | pass@k | avg s | cost USD\n");
    for c in cells {
        let at: Vec<String> = ks(c.runs)
            .into_iter()
            .map(|k| format!("@{k}={:.2}", pass_at_k(c.runs, c.passes, k)))
            .collect();
        out.push_str(&format!(
            "{} | {} | {}/{} | {} | {:.1} | {}\n",
            if c.model.is_empty() {
                "(workflow's own)"
            } else {
                &c.model
            },
            c.task,
            c.passes,
            c.runs,
            at.join(" "),
            c.avg_secs,
            c.cost_usd.map_or("n/a".to_string(), |x| format!("{x:.4}")),
        ));
        for failure in &c.failures {
            out.push_str(&format!("    - {failure}\n"));
        }
    }
    out
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Gives a loaded workflow its workspace, prompt and model (each `None` keeps the workflow's own).
type Prepare<'a> =
    &'a (dyn Fn(&mut WorkflowGraph, Option<&str>, Option<&str>, Option<&str>) + Sync);

/// Runs every task `repetitions` times for each model. `load` reads the workflow; `prepare`
/// gives it its workspace, prompt and model. `progress` is told after each run.
pub async fn run(
    spec: &Spec,
    base: &Path,
    load: &(dyn Fn(&str) -> Result<WorkflowGraph, String> + Sync),
    prepare: Prepare<'_>,
    progress: &(dyn Fn(&RunRecord) + Sync),
) -> Result<Vec<RunRecord>, String> {
    let workflow_path = base.join(&spec.workflow);
    let reference = if workflow_path.is_file() {
        workflow_path.to_string_lossy().into_owned()
    } else {
        spec.workflow.clone()
    };
    let fixture: Option<PathBuf> = spec.workspace.as_ref().map(|w| base.join(w));
    if let Some(dir) = &fixture {
        if !dir.is_dir() {
            return Err(format!(
                "the workspace folder {} does not exist",
                dir.display()
            ));
        }
    }
    let models: Vec<String> = if spec.models.is_empty() {
        vec![String::new()]
    } else {
        spec.models.clone()
    };
    let mut records = Vec::new();
    let mut counter = 0u64;
    for model in &models {
        for task in &spec.tasks {
            for rep in 1..=spec.repetitions {
                counter += 1;
                let started = Instant::now();
                let run_id = format!("eval-{}-{counter}", std::process::id());
                let mut graph =
                    load(&reference).map_err(|e| format!("cannot load the workflow: {e}"))?;
                let scratch = tempfile::tempdir()
                    .map_err(|e| format!("cannot make a working folder: {e}"))?;
                let workspace = match &fixture {
                    Some(dir) => {
                        copy_dir(dir, scratch.path())
                            .map_err(|e| format!("cannot copy the workspace: {e}"))?;
                        Some(scratch.path().to_string_lossy().into_owned())
                    }
                    None => None,
                };
                prepare(
                    &mut graph,
                    workspace.as_deref(),
                    task.prompt.as_deref(),
                    (!model.is_empty()).then_some(model.as_str()),
                );
                let timeout = Duration::from_secs(
                    task.timeout_secs
                        .or(spec.timeout_secs)
                        .unwrap_or(DEFAULT_TIMEOUT_SECS)
                        .max(1),
                );
                let observed = suite::observe_run(&run_id, graph.clone(), None, timeout).await;
                let failures = suite::check(&task.expect, &observed, &graph);
                let usage =
                    crate::runstore::global().and_then(|store| store.run_usage(&run_id).ok());
                let number = |key: &str| {
                    usage
                        .as_ref()
                        .and_then(|u| u.get(key))
                        .and_then(Value::as_f64)
                };
                let record = RunRecord {
                    model: model.clone(),
                    task: task.name.clone(),
                    passed: failures.is_empty(),
                    failures,
                    millis: started.elapsed().as_millis(),
                    cost_usd: number("costUsd"),
                    tokens: (number("promptTokens").unwrap_or(0.0)
                        + number("completionTokens").unwrap_or(0.0))
                        as u64,
                };
                let _ = rep;
                progress(&record);
                records.push(record);
            }
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(model: &str, task: &str, passed: bool, cost: Option<f64>) -> RunRecord {
        RunRecord {
            model: model.into(),
            task: task.into(),
            passed,
            failures: if passed {
                vec![]
            } else {
                vec![format!("{task} failed")]
            },
            millis: 2000,
            cost_usd: cost,
            tokens: 100,
        }
    }

    #[test]
    fn pass_at_k_matches_the_known_values() {
        assert_eq!(pass_at_k(10, 0, 1), 0.0);
        assert_eq!(pass_at_k(10, 10, 5), 1.0);
        assert!(
            (pass_at_k(10, 3, 1) - 0.3).abs() < 1e-12,
            "pass@1 is the pass rate"
        );
        // 1 - C(7,2)/C(10,2) = 1 - 21/45
        assert!((pass_at_k(10, 3, 2) - (1.0 - 21.0 / 45.0)).abs() < 1e-12);
        assert_eq!(
            pass_at_k(4, 1, 4),
            1.0,
            "all four runs include the passing one"
        );
        assert!(
            pass_at_k(3, 1, 5).is_nan(),
            "cannot draw more runs than were made"
        );
    }

    #[test]
    fn runs_are_grouped_by_model_and_task_with_cost_and_samples_of_failures() {
        let records = vec![
            record("a", "t1", true, Some(0.01)),
            record("a", "t1", false, Some(0.03)),
            record("b", "t1", true, None),
            record("a", "t2", true, Some(0.02)),
        ];
        let cells = summarise(&records);
        assert_eq!(cells.len(), 3);
        assert_eq!((cells[0].runs, cells[0].passes), (2, 1));
        assert!((cells[0].cost_usd.unwrap() - 0.04).abs() < 1e-12);
        assert_eq!(cells[0].failures, vec!["t1 failed".to_string()]);
        assert!((cells[0].avg_secs - 2.0).abs() < 1e-9);
        assert_eq!(
            cells[1].cost_usd, None,
            "an unknown cost stays unknown instead of looking free"
        );
        let spec =
            parse_spec(r#"{"workflow":"w","repetitions":2,"tasks":[{"name":"t1"}]}"#).unwrap();
        let json = report_json(&spec, &cells);
        assert_eq!(json["runs"], 4);
        assert_eq!(json["results"][0]["passAtK"]["pass@2"], 1.0);
        assert!(
            report_text(&cells).contains("a | t1 | 1/2 | @1=0.50 @2=1.00"),
            "{}",
            report_text(&cells)
        );
    }

    #[test]
    fn a_bad_spec_says_what_is_wrong() {
        assert!(parse_spec(r#"{"workflow":"w","tasks":[]}"#)
            .unwrap_err()
            .contains("no tasks"));
        assert!(
            parse_spec(r#"{"workflow":"w","repetitions":0,"tasks":[{"name":"a"}]}"#)
                .unwrap_err()
                .contains("repetitions")
        );
        assert!(
            parse_spec(r#"{"workflow":"w","tasks":[{"name":"a"},{"name":"a"}]}"#)
                .unwrap_err()
                .contains("unique")
        );
        assert!(parse_spec("nope").unwrap_err().contains("not valid"));
    }

    fn graph_for_eval() -> WorkflowGraph {
        use crate::engine::types::{GraphEdge, GraphNode, GraphNodeData};
        let node = |id: &str, kind: &str, config: Value| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        };
        let edge = |a: &str, b: &str| GraphEdge {
            id: format!("{a}-{b}"),
            source: a.into(),
            source_handle: Some("exec".into()),
            target: b.into(),
            target_handle: Some("exec".into()),
        };
        WorkflowGraph {
            name: "eval".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ".", "prompt": "x"})),
                node("say", "shell", json!({"command": "echo hello"})),
                node("out", "output", json!({"labelTemplate": "got {{stdout}}"})),
            ],
            edges: vec![edge("in", "say"), edge("say", "out")],
        }
    }

    #[tokio::test]
    async fn runs_are_repeated_in_their_own_copy_of_the_workspace_and_judged_by_their_expectations()
    {
        let base = tempfile::tempdir().unwrap();
        std::fs::create_dir(base.path().join("fixture")).unwrap();
        std::fs::write(base.path().join("fixture").join("data.txt"), "seed").unwrap();
        let spec = parse_spec(
            r#"{"workflow":"w","workspace":"fixture","repetitions":2,"tasks":[
            {"name":"right","expect":{"output":{"contains":"got hello"}}},
            {"name":"wrong","expect":{"output":{"contains":"got goodbye"}}}]}"#,
        )
        .unwrap();
        let used = std::sync::Mutex::new(Vec::<String>::new());
        let load = |_: &str| Ok(graph_for_eval());
        let prepare = |graph: &mut WorkflowGraph,
                       workspace: Option<&str>,
                       prompt: Option<&str>,
                       model: Option<&str>| {
            assert!(prompt.is_none() && model.is_none());
            let ws = workspace.expect("a copy of the fixture").to_string();
            assert_eq!(
                std::fs::read_to_string(Path::new(&ws).join("data.txt")).unwrap(),
                "seed"
            );
            used.lock().unwrap().push(ws.clone());
            graph.nodes[0]
                .data
                .config
                .insert("workspace".into(), json!(ws));
        };
        let seen = std::sync::Mutex::new(0usize);
        let progress = |_: &RunRecord| *seen.lock().unwrap() += 1;
        let records = run(&spec, base.path(), &load, &prepare, &progress)
            .await
            .unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(*seen.lock().unwrap(), 4);
        let cells = summarise(&records);
        assert_eq!(
            (cells[0].task.as_str(), cells[0].passes, cells[0].runs),
            ("right", 2, 2),
            "{:?}",
            records
        );
        assert_eq!((cells[1].task.as_str(), cells[1].passes), ("wrong", 0));
        assert!(
            cells[1].failures[0].contains("got goodbye"),
            "{:?}",
            cells[1].failures
        );
        let dirs = used.lock().unwrap().clone();
        assert_eq!(
            dirs.iter().collect::<std::collections::BTreeSet<_>>().len(),
            4,
            "every run has its own folder"
        );
        assert!(!base.path().join("fixture").join("extra").exists());
    }

    #[tokio::test]
    async fn a_missing_workspace_folder_is_reported_before_anything_runs() {
        let base = tempfile::tempdir().unwrap();
        let spec =
            parse_spec(r#"{"workflow":"w","workspace":"nowhere","tasks":[{"name":"a"}]}"#).unwrap();
        let load = |_: &str| Ok(graph_for_eval());
        let prepare = |_: &mut WorkflowGraph, _: Option<&str>, _: Option<&str>, _: Option<&str>| {};
        let error = run(&spec, base.path(), &load, &prepare, &|_| {})
            .await
            .unwrap_err();
        assert!(error.contains("does not exist"), "{error}");
    }
}
