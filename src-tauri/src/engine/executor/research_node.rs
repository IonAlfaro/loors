//! The `research_state` node: writes to, or reads from, the run's research notebook.

use super::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind};
use serde_json::Value;

/// The `research_state` node: writes to, or reads from, the run's research store.
pub(super) fn run_research_state_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use crate::research_store::{self, kind_name, Kind};
    let iter = ctx.iteration;
    let Some(store) = research_store::current() else {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "The research store is only available inside a run.".into(),
        );
    };
    let op = node.text("op", "record");
    let output = match op.as_str() {
        "digest" => store.digest(node.number("chars", research_store::DEFAULT_DIGEST_CHARS as u64).clamp(200, 100_000) as usize),
        "open_claims" => store.open_claims(),
        "dead_ends" => store.dead_ends(),
        "report" => store.report(&ctx.render_template(&node.text("title", "Research report"))).to_string(),
        "record" => {
            let kind_text = node.text("kind", "claim");
            let Some(kind) = Kind::parse(&kind_text) else {
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Unknown research kind '{kind_text}' (claim, evidence, source, dead_end, question)."));
            };
            let mut fields = serde_json::Map::new();
            for field in ["text", "status", "claim", "stance", "why", "source", "url", "path"] {
                let value = ctx.render_template(&node.text(field, ""));
                if !value.trim().is_empty() {
                    fields.insert(field.to_string(), Value::String(value.trim().to_string()));
                }
            }
            let key = ctx.render_template(&node.text("key", ""));
            match store.record(kind, Some(&key), &node.id, fields) {
                Ok(done) => {
                    log(iter, LogStreamKind::System, format!("Research: {} '{}' {}.", kind_name(done.kind), done.key, if done.changed { "recorded" } else { "already up to date" }));
                    serde_json::json!({ "kind": kind_name(done.kind), "key": done.key, "changed": done.changed }).to_string()
                }
                Err(why) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Research store: {why}")),
            }
        }
        other => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Unknown research_state op '{other}' (record, digest, open_claims, dead_ends, report).")),
    };
    ctx.last.custom_output = output;
    NodeStepOutcome::Continue("exec".into())
}

#[cfg(test)]
mod research_node_tests {
    use super::*;
    use crate::engine::executor::execute_graph;
    use crate::engine::types::GraphNodeData;
    use crate::engine::types::{EngineEvent, GraphEdge, WorkflowGraph};
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use crate::research_store::{campaign_dir, Kind, Store};
    use crate::tools::ToolStatus;
    use serde_json::json;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}-{port}-{target}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::default(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn store(ws: &Path, campaign: &str) -> Store {
        Store::new(campaign_dir(ws.to_str().unwrap(), campaign, campaign))
    }

    #[tokio::test]
    async fn nodes_record_and_the_run_can_run_again_without_duplicating() {
        let ws = tempfile::tempdir().unwrap();
        let graph = || WorkflowGraph {
            name: "notes".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "17", "researchCampaign": "notes"}),
                ),
                node(
                    "claim",
                    "research_state",
                    json!({"op": "record", "kind": "claim", "key": "c1", "text": "{{prompt}} is prime"}),
                ),
                node(
                    "proof",
                    "research_state",
                    json!({"op": "record", "kind": "evidence", "key": "e1", "claim": "c1", "text": "no divisor up to 4", "stance": "supports"}),
                ),
                node("read", "research_state", json!({"op": "digest"})),
                node("done", "output", json!({"label": "ok"})),
            ],
            edges: vec![
                edge("in", "exec", "claim"),
                edge("claim", "exec", "proof"),
                edge("proof", "exec", "read"),
                edge("read", "exec", "done"),
            ],
        };
        let (outcome, summary) = run(graph(), "notes-1").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        let state = store(ws.path(), "notes").state();
        assert_eq!(state.entries.len(), 2, "{state:?}");
        assert_eq!(
            state.get(Kind::Claim, "c1").unwrap().data["text"],
            "17 is prime"
        );
        run(graph(), "notes-2").await;
        assert_eq!(
            store(ws.path(), "notes").state().entries.len(),
            2,
            "a second run on the same campaign updates, not duplicates"
        );
        assert!(store(ws.path(), "notes")
            .digest(2000)
            .contains("(open, 1 evidence)"));
    }

    #[tokio::test]
    async fn running_a_harness_again_continues_its_notebook_without_naming_a_campaign() {
        let ws = tempfile::tempdir().unwrap();
        let graph = |key: &str| WorkflowGraph {
            name: "my workflow".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "x"}),
                ),
                node(
                    "claim",
                    "research_state",
                    json!({"op": "record", "kind": "claim", "key": key, "text": "a claim"}),
                ),
                node("done", "output", json!({"label": "ok"})),
            ],
            edges: vec![edge("in", "exec", "claim"), edge("claim", "exec", "done")],
        };
        run(graph("c1"), "first-run").await;
        run(graph("c2"), "second-run").await;
        let state = store(ws.path(), "my workflow").state();
        assert!(
            state.get(Kind::Claim, "c1").is_some() && state.get(Kind::Claim, "c2").is_some(),
            "{state:?}"
        );
    }

    #[tokio::test]
    async fn parallel_branches_write_to_the_same_store() {
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "branches".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go", "researchCampaign": "branches"}),
                ),
                node("fan", "parallel_fanout", json!({"useWorktrees": false})),
                node(
                    "a",
                    "research_state",
                    json!({"op": "record", "kind": "claim", "key": "from-a", "text": "branch A found this"}),
                ),
                node(
                    "b",
                    "research_state",
                    json!({"op": "record", "kind": "dead_end", "key": "from-b", "text": "branch B ruled this out", "why": "slow"}),
                ),
            ],
            edges: vec![
                edge("in", "exec", "fan"),
                edge("fan", "branch_a", "a"),
                edge("fan", "branch_b", "b"),
            ],
        };
        let (outcome, summary) = run(graph, "branches-1").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        let state = store(ws.path(), "branches").state();
        assert!(
            state.get(Kind::Claim, "from-a").is_some()
                && state.get(Kind::DeadEnd, "from-b").is_some(),
            "{state:?}"
        );
    }

    #[tokio::test]
    async fn a_node_cannot_write_a_score_or_a_reserved_key_and_bad_settings_stop_the_run() {
        let ws = tempfile::tempdir().unwrap();
        for (config, expected) in [
            (
                json!({"op": "record", "kind": "score", "key": "x", "text": "1"}),
                "written by verifiers",
            ),
            (
                json!({"op": "record", "kind": "source", "key": "baseline:default", "url": "https://x"}),
                "reserved",
            ),
            (
                json!({"op": "record", "kind": "claim", "key": "c1"}),
                "needs its `text`",
            ),
            (
                json!({"op": "record", "kind": "nope"}),
                "Unknown research kind",
            ),
            (json!({"op": "explode"}), "Unknown research_state op"),
        ] {
            let graph = WorkflowGraph {
                name: "bad".into(),
                nodes: vec![
                    node(
                        "in",
                        "task_input",
                        json!({"workspace": ws.path(), "prompt": "go", "researchCampaign": "bad"}),
                    ),
                    node("rs", "research_state", config),
                ],
                edges: vec![edge("in", "exec", "rs")],
            };
            let (outcome, summary) = run(graph, "bad-1").await;
            assert!(
                matches!(outcome, RunOutcomeKind::Failed) && summary.contains(expected),
                "{expected}: {outcome:?} {summary}"
            );
        }
        assert!(store(ws.path(), "bad").state().entries.is_empty());
    }

    #[tokio::test]
    async fn the_file_tools_refuse_to_touch_the_research_store() {
        let ws = tempfile::tempdir().unwrap();
        let dir = ws.path().join(".loors/research/r");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("events.jsonl"), "{}\n").unwrap();
        let path = ws.path().to_str().unwrap();
        for (tool, args) in [
            (
                "write_file",
                json!({"path": ".loors/research/r/events.jsonl", "content": "forged"}),
            ),
            (
                "edit_file",
                json!({"path": ".loors/research/r/events.jsonl", "old_text": "{}", "new_text": "x"}),
            ),
            (
                "delete_file",
                json!({"path": "./.LOORS/Research/r/events.jsonl"}),
            ),
        ] {
            let result =
                crate::tools::execute_tool_result_cancellable(path, tool, &args, None).await;
            assert!(
                matches!(result.status, ToolStatus::Denied),
                "{tool}: {result:?}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("events.jsonl")).unwrap(),
            "{}\n"
        );
        let ok = crate::tools::execute_tool_result_cancellable(
            path,
            "write_file",
            &json!({"path": "notes.txt", "content": "fine"}),
            None,
        )
        .await;
        assert!(matches!(ok.status, ToolStatus::Success), "{ok:?}");
    }
}
