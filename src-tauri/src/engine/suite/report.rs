#![allow(unused_imports)]

use super::super::effects::{Call, EffectPolicy, Mode};
use super::super::executor::{execute_graph, EventEmitter, GateSlot};
use super::super::types::{EngineEvent, NodeStatusKind, RunOutcomeKind, WorkflowGraph};
use super::*;
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) fn xml(text: &str) -> String {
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
        use super::super::super::research_store::{campaign_dir, Kind, Store};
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
