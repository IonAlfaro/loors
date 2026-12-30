//! Which steps may be repeated, and which runs can be resumed.

use super::*;
use crate::engine::types::{GraphNodeData, HumanDecision};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) fn node(kind: &str, config: Value) -> GraphNode {
    GraphNode {
        id: "n".into(),
        data: GraphNodeData {
            kind: kind.into(),
            title: "Node".into(),
            config: config
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        },
    }
}

pub(super) fn is_safe(kind: &str, config: Value) -> bool {
    repeat_safety(&node(kind, config)) == RepeatSafety::Repeatable
}

#[test]
pub(super) fn policy_parsing_and_defaults() {
    assert_eq!(ResumePolicy::parse("").unwrap(), ResumePolicy::Safe);
    assert_eq!(ResumePolicy::parse("SAFE").unwrap(), ResumePolicy::Safe);
    assert_eq!(ResumePolicy::parse("all").unwrap(), ResumePolicy::All);
    assert_eq!(ResumePolicy::parse("off").unwrap(), ResumePolicy::Off);
    assert!(ResumePolicy::parse("sometimes")
        .unwrap_err()
        .contains("LOORS_RESUME_RUNS"));
}

#[test]
pub(super) fn reads_and_model_calls_are_safe_to_repeat_and_effects_are_not() {
    for kind in [
        "task_input",
        "condition",
        "llm_judge",
        "output",
        "for_each",
        "knowledge_rag",
        "human_gate",
        "read_document",
    ] {
        assert!(is_safe(kind, json!({})), "{kind}");
    }
    for kind in [
        "agent",
        "email",
        "notify",
        "shell",
        "subgraph",
        "swarm",
        "parallel_fanout",
        "custom",
        "create_excel",
        "create_csv",
        "create_word",
        "create_pdf",
        "something_new",
    ] {
        assert!(!is_safe(kind, json!({})), "{kind}");
    }
}

#[test]
pub(super) fn every_workflow_node_declares_a_resume_policy() {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../src/types/workflow-contract.json"
    ))
    .unwrap();
    let nodes = contract["nodes"].as_object().unwrap();
    for (kind, spec) in nodes {
        let policy = spec["resumePolicy"].as_str().unwrap_or("");
        assert!(
            matches!(policy, "repeatable" | "unsafe" | "conditional"),
            "{kind} has no valid resume policy"
        );
        if policy == "conditional" {
            assert!(
                matches!(
                    kind.as_str(),
                    "read_document"
                        | "memory_file"
                        | "git_checkpoint"
                        | "http_request"
                        | "database"
                        | "research_state"
                        | "verifier"
                ),
                "{kind} needs conditional policy implementation"
            );
        }
    }
}

#[test]
pub(super) fn the_node_configuration_changes_the_classification() {
    assert!(!is_safe("read_document", json!({"renderPages":true})));
    assert!(is_safe("http_request", json!({})));
    assert!(is_safe("http_request", json!({"method": "get"})));
    assert!(!is_safe("http_request", json!({"method": "POST"})));
    assert!(!is_safe("http_request", json!({"method": "delete"})));
    assert!(is_safe("database", json!({"mode": "read"})));
    assert!(!is_safe("database", json!({"mode": "write"})));
    assert!(is_safe("memory_file", json!({"mode": "write"})));
    assert!(!is_safe("memory_file", json!({"mode": "append"})));
    assert!(is_safe("git_checkpoint", json!({"mode": "diff"})));
    assert!(!is_safe(
        "git_checkpoint",
        json!({"mode": "delivery_publish"})
    ));
}

#[test]
pub(super) fn resume_safe_overrides_the_kind() {
    assert!(is_safe("email", json!({"resumeSafe": true})));
    assert!(!is_safe("output", json!({"resumeSafe": false})));
}

pub(super) fn store() -> (tempfile::TempDir, Arc<RunStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(RunStore::open(&dir.path().join("loors.db")).unwrap());
    (dir, store)
}

pub(super) fn graph(next_kind: &str, workspace: &std::path::Path) -> WorkflowGraph {
    serde_json::from_value(json!({
            "name": "Resumable",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{"workspace":workspace,"prompt":"batch"}}},
                {"id":"next","data":{"kind": next_kind,"title":"Next","config":{"message":"ok?","previewTemplate":"x","label":"done {{prompt}}","timeoutMinutes":1}}}
            ],
            "edges":[{"id":"e","source":"input","sourceHandle":"exec","target":"next"}]
        }))
        .unwrap()
}

/// Stores a run as it would be left by a crash: running, with a checkpoint at `next`.
pub(super) fn store_interrupted(
    store: &RunStore,
    run_id: &str,
    graph: &WorkflowGraph,
    hash_override: Option<&str>,
) {
    let hash = hex::encode(graph_fingerprint(graph).unwrap());
    store.record(&EngineEvent::RunStarted {
        run_id: run_id.into(),
        workflow_name: graph.name.clone(),
    });
    store.record_graph(run_id, &hash, serde_json::to_string(graph).unwrap());
    let ctx = super::super::super::types::ExecutionContext {
        iteration: 1,
        initial_prompt: "batch".into(),
        current_prompt: "batch".into(),
        workspace: graph.nodes[0].data.config["workspace"]
            .as_str()
            .unwrap()
            .into(),
        ..Default::default()
    };
    let checkpoint = RunCheckpoint {
        schema_version: super::super::super::types::CHECKPOINT_SCHEMA_VERSION,
        run_id: run_id.into(),
        graph_hash: hash_override.unwrap_or(&hash).into(),
        next_node: Some("next".into()),
        steps: 1,
        elapsed_ms: 1000,
        llm_budget_remaining: None,
        ctx,
    };
    store.record_checkpoint(run_id, 1, Some("next"), checkpoint.to_json().unwrap());
    store.flush();
    let conn = rusqlite::Connection::open(store.path_for_tests()).unwrap();
    conn.execute(
        "UPDATE runs SET status = 'interrupted' WHERE run_id = ?1",
        rusqlite::params![run_id],
    )
    .unwrap();
}

#[test]
pub(super) fn a_plan_requires_a_consistent_checkpoint_and_graph() {
    let (_db, store) = store();
    let ws = tempfile::tempdir().unwrap();
    let g = graph("output", ws.path());
    store_interrupted(&store, "ok", &g, None);
    let plan_ok = plan(&store, "ok", ResumePolicy::Safe).unwrap();
    assert_eq!(plan_ok.checkpoint.next_node.as_deref(), Some("next"));

    store_interrupted(&store, "tampered", &g, Some(&"0".repeat(64)));
    assert!(plan(&store, "tampered", ResumePolicy::Safe)
        .unwrap_err()
        .contains("does not match"));
    assert!(plan(&store, "missing", ResumePolicy::Safe)
        .unwrap_err()
        .contains("no checkpoint"));
    assert!(plan(&store, "ok", ResumePolicy::Off).is_err());
}

#[test]
pub(super) fn the_policy_decides_whether_an_unsafe_node_is_repeated() {
    let (_db, store) = store();
    let ws = tempfile::tempdir().unwrap();
    let g = graph("notify", ws.path());
    store_interrupted(&store, "mail", &g, None);
    let refused = plan(&store, "mail", ResumePolicy::Safe).expect_err("unsafe node under `safe`");
    assert!(
        refused.contains("Needs a person") && refused.contains("notification"),
        "{refused}"
    );
    assert!(plan(&store, "mail", ResumePolicy::All).is_ok());
}

#[test]
pub(super) fn a_run_that_cannot_be_resumed_is_annotated_and_stays_interrupted() {
    let (_db, store) = store();
    let ws = tempfile::tempdir().unwrap();
    store_interrupted(&store, "mail", &graph("notify", ws.path()), None);
    let engine = EngineManager::default();
    let sink: ResumeSink = Arc::new(|_, _| {});
    let report = resume_run(
        &store,
        &engine,
        RuntimeBackendKind::Cpu,
        "mail",
        ResumePolicy::Safe,
        &sink,
        false,
    );
    assert!(matches!(report, ResumeReport::Skipped { .. }), "{report:?}");
    let run = store.get_run("mail").unwrap().unwrap();
    assert_eq!(run.status, "interrupted");
    assert!(run.summary.contains("Needs a person"), "{}", run.summary);
    assert_eq!(run.resume_attempts, 0);
}

#[test]
pub(super) fn only_one_process_can_claim_a_run_and_attempts_are_limited() {
    let (_db, store) = store();
    let ws = tempfile::tempdir().unwrap();
    store_interrupted(&store, "claimed", &graph("output", ws.path()), None);
    assert_eq!(store.resumable_runs().unwrap().len(), 1);
    assert!(store.claim_for_resume("claimed", false).unwrap());
    assert!(
        !store.claim_for_resume("claimed", false).unwrap(),
        "already running"
    );
    assert!(store.resumable_runs().unwrap().is_empty());

    // After repeated interruptions the run stops being offered for automatic resuming.
    let conn = rusqlite::Connection::open(store.path_for_tests()).unwrap();
    conn.execute(
        "UPDATE runs SET status = 'interrupted', resume_attempts = ?1 WHERE run_id = 'claimed'",
        rusqlite::params![crate::runstore::MAX_RESUME_ATTEMPTS],
    )
    .unwrap();
    assert!(store.resumable_runs().unwrap().is_empty());
}

#[tokio::test]
pub(super) async fn an_interrupted_run_continues_from_its_checkpoint_without_repeating_finished_nodes(
) {
    let (_db, store) = store();
    let ws = tempfile::tempdir().unwrap();
    let g = graph("human_gate", ws.path());
    store_interrupted(&store, "run-resume", &g, None);

    let engine = EngineManager::default();
    let events: Arc<Mutex<Vec<EngineEvent>>> = Arc::default();
    let approved = Arc::new(AtomicBool::new(false));
    let sink: ResumeSink = {
        let (engine, events, approved) = (engine.clone(), events.clone(), approved.clone());
        Arc::new(move |tab, ev| {
            if let EngineEvent::HumanGateWaiting { request_id, .. } = &ev {
                // The person answers once the resumed run asks again.
                let decision = HumanDecision {
                    request_id: request_id.clone(),
                    approved: true,
                    ..Default::default()
                };
                approved.store(
                    engine.resolve_human_gate_for(Some(tab), decision).is_ok(),
                    Ordering::SeqCst,
                );
            }
            events.lock().unwrap().push(ev);
        })
    };

    let reports = crate::runstore::with_store(store.clone(), async {
        resume_interrupted(&engine, RuntimeBackendKind::Cpu, ResumePolicy::Safe, &sink)
    })
    .await;
    assert_eq!(
        reports,
        [ResumeReport::Started {
            run_id: "run-resume".into()
        }]
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        store.flush();
        if store.get_run("run-resume").unwrap().unwrap().status == "completed" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the resumed run did not finish: {:?}",
            store.get_run("run-resume")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        approved.load(Ordering::SeqCst),
        "the gate was asked again and answered"
    );
    let events = events.lock().unwrap();
    assert!(
        matches!(events.first(), Some(EngineEvent::RunResumed { from_node: Some(n), step: 1, .. }) if n == "next"),
        "{:?}",
        events.first()
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::RunStarted { .. })),
        "a resumed run does not start over"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::NodeStatus { node_id, .. } if node_id == "input")),
        "the node that had already finished is not run again"
    );
    let run = store.get_run("run-resume").unwrap().unwrap();
    assert_eq!(run.resume_attempts, 1);
    assert!(
        store.latest_checkpoint("run-resume").unwrap().is_none(),
        "completed runs drop their checkpoint"
    );
    let kinds: Vec<String> = store
        .run_events("run-resume", 0, 100)
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(
        kinds.contains(&"run_started".to_string()) && kinds.contains(&"run_resumed".to_string()),
        "{kinds:?}"
    );
}

pub(super) fn new_gate(run_id: &str, request_id: &str) -> crate::runstore::NewGate {
    crate::runstore::NewGate {
        request_id: request_id.into(),
        run_id: run_id.into(),
        node_id: "next".into(),
        node_title: "Gate".into(),
        iteration: 0,
        message: "Approve?".into(),
        preview: String::new(),
        channels: vec![],
        timeout_ms: Some(600_000),
        form_schema: None,
        form_initial: None,
        four_eyes: false,
        deadline_ms: None,
    }
}

pub(super) async fn wait_for_status(store: &RunStore, run_id: &str, status: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        store.flush();
        if store.get_run(run_id).unwrap().unwrap().status == status {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the run did not reach {status}: {:?}",
            store.get_run(run_id)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
