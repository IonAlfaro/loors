//! Resuming interrupted runs from their last checkpoint.
//!
//! A run is *interrupted* when the process that owned it disappeared (crash, kill, restart).
//! Its last checkpoint holds the full run state and names the node to continue from, and the
//! history database keeps the exact graph the run started with.
//!
//! Continuing repeats that node, because the engine cannot know how far it got. That is harmless
//! for a read or a model call and harmful for sending an email twice, so nodes are classified
//! ([`repeat_safety`]) and a [`ResumePolicy`] decides what is continued without asking:
//!
//! - `safe` (default for services): only when the node to repeat has no external side effect.
//! - `all`: any node (at-least-once). Use it only when the repeated effect is acceptable.
//! - `off`: never automatically.
//!
//! A run that is not resumed stays `interrupted`, with the reason in its summary, and can be
//! continued by a person (`resume_run` RPC).

use std::sync::Arc;

use serde_json::Value;

use super::executor::{graph_fingerprint, EngineManager};
use super::types::{EngineEvent, GraphNode, RunCheckpoint, RunOutcomeKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::runstore::RunStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePolicy {
    Off,
    Safe,
    All,
}

impl ResumePolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "no" => Ok(Self::Off),
            "" | "safe" => Ok(Self::Safe),
            "all" | "always" => Ok(Self::All),
            other => Err(format!(
                "Invalid LOORS_RESUME_RUNS '{other}' (use off, safe or all)."
            )),
        }
    }

    /// Reads `LOORS_RESUME_RUNS`; an invalid value disables automatic resuming.
    pub fn from_env() -> Self {
        match std::env::var("LOORS_RESUME_RUNS") {
            Ok(raw) => Self::parse(&raw).unwrap_or_else(|err| {
                eprintln!("{err} Interrupted runs will not be resumed automatically.");
                Self::Off
            }),
            Err(_) => Self::Safe,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatSafety {
    Repeatable,
    /// Repeating the node could duplicate an external effect; the text says why.
    Unsafe(String),
}

fn cfg_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim()
        .to_string()
}

/// Whether running `node` a second time is free of external side effects.
///
/// `resumeSafe: true|false` in a node's configuration overrides the classification.
/// Unknown node kinds are treated as unsafe.
pub fn repeat_safety(node: &GraphNode) -> RepeatSafety {
    if let Some(forced) = node.data.config.get("resumeSafe").and_then(Value::as_bool) {
        return if forced {
            RepeatSafety::Repeatable
        } else {
            RepeatSafety::Unsafe(format!(
                "node '{}' is marked resumeSafe=false",
                node.data.title
            ))
        };
    }
    let kind = node.data.kind.as_str();
    let Some(spec) = super::workflow_contract::node(kind) else {
        return RepeatSafety::Unsafe(format!(
            "unknown node kind '{kind}' (node '{}')",
            node.data.title
        ));
    };
    let unsafe_because =
        |why: &str| RepeatSafety::Unsafe(format!("{why} (node '{}')", node.data.title));
    match spec.get("resumePolicy").and_then(Value::as_str) {
        Some("repeatable") => return RepeatSafety::Repeatable,
        Some("unsafe") => {
            let reason = spec
                .get("resumeReason")
                .and_then(Value::as_str)
                .unwrap_or("this node may have side effects");
            return unsafe_because(reason);
        }
        Some("conditional") => {}
        _ => {
            return unsafe_because("the workflow contract has no valid resume policy for this node")
        }
    }
    match kind {
        "read_document" if super::document_nodes::renders_pages(node) => {
            unsafe_because("rendering pages writes files")
        }
        "read_document" => RepeatSafety::Repeatable,
        "memory_file" => match cfg_str(node, "mode", "read").as_str() {
            "append" => unsafe_because("appending to a file twice duplicates the text"),
            _ => RepeatSafety::Repeatable,
        },
        "git_checkpoint" => match cfg_str(node, "mode", "diff").as_str() {
            "diff" => RepeatSafety::Repeatable,
            _ => unsafe_because("it creates commits or branches"),
        },
        "http_request" => match cfg_str(node, "method", "GET").to_ascii_uppercase().as_str() {
            "GET" | "HEAD" | "OPTIONS" => RepeatSafety::Repeatable,
            method => unsafe_because(&format!("a {method} request may be applied twice")),
        },
        "database" => match cfg_str(node, "mode", "read").to_ascii_lowercase().as_str() {
            "write" => unsafe_because("a database write may be applied twice"),
            _ => RepeatSafety::Repeatable,
        },
        "email" => unsafe_because("an email could be sent or collected twice"),
        "notify" => unsafe_because("a notification could be sent twice"),
        "shell" => unsafe_because("a shell command may have side effects"),
        // Entries with a key are updated in place; one without a key is a new entry every time.
        "research_state" => {
            if cfg_str(node, "op", "record") == "record"
                && cfg_str(node, "key", "").trim().is_empty()
            {
                unsafe_because("an entry without a key would be written twice")
            } else {
                RepeatSafety::Repeatable
            }
        }
        "verifier" => match cfg_str(node, "runner", "command").as_str() {
            // Only reads files and public pages (or records the first baseline, which is kept once written).
            "citation" | "none" => RepeatSafety::Repeatable,
            _ => unsafe_because("its checking command may have side effects"),
        },
        "select" => RepeatSafety::Repeatable,
        // Same address, same file and key: a second ingestion changes nothing.
        "knowledge_ingest" => RepeatSafety::Repeatable,
        "kernel" => unsafe_because("its session's variables are lost when the run restarts"),
        "subgraph" | "swarm" | "custom" => {
            unsafe_because("it runs other nodes whose effects are not tracked")
        }
        _ => unsafe_because("a conditional resume policy was declared without an implementation"),
    }
}

/// Everything needed to continue one run.
#[derive(Debug)]
pub struct ResumePlan {
    pub run_id: String,
    pub graph: WorkflowGraph,
    pub checkpoint: RunCheckpoint,
}

/// Loads and checks what is needed to resume `run_id`, or says why it cannot be done under `policy`.
pub fn plan(store: &RunStore, run_id: &str, policy: ResumePolicy) -> Result<ResumePlan, String> {
    if policy == ResumePolicy::Off {
        return Err("Automatic resuming is off (LOORS_RESUME_RUNS=off).".into());
    }
    let checkpoint = store
        .latest_checkpoint(run_id)?
        .ok_or_else(|| "The run has no checkpoint.".to_string())?;
    let Some(next) = checkpoint.next_node.clone() else {
        return Err("The checkpoint has no node left to run.".into());
    };
    let (stored_hash, graph_json) = store
        .run_graph(run_id)?
        .ok_or_else(|| "The graph the run started with was not stored.".to_string())?;
    let graph: WorkflowGraph = serde_json::from_str(&graph_json)
        .map_err(|e| format!("The stored graph is unreadable: {e}"))?;
    let actual = hex::encode(graph_fingerprint(&graph)?);
    if actual != stored_hash || actual != checkpoint.graph_hash {
        return Err(
            "The stored graph does not match the checkpoint (the data is inconsistent).".into(),
        );
    }
    let node = graph.nodes.iter().find(|n| n.id == next).ok_or_else(|| {
        format!("The checkpoint points at node '{next}', which is not in the graph.")
    })?;
    if policy == ResumePolicy::Safe {
        if let RepeatSafety::Unsafe(why) = repeat_safety(node) {
            return Err(format!("Needs a person to decide: continuing would repeat a node that is not safe to repeat — {why}."));
        }
    }
    Ok(ResumePlan {
        run_id: run_id.to_string(),
        graph,
        checkpoint,
    })
}

/// What happened to one interrupted run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeReport {
    Started { run_id: String },
    Skipped { run_id: String, reason: String },
}

/// Receives the events of resumed runs together with the tab they run in.
pub type ResumeSink = Arc<dyn Fn(&str, EngineEvent) + Send + Sync>;

/// Resume one run: check it, claim it so no other process does, and start it. `manual` means a
/// person asked for it, which also allows replaying a run that failed, was exhausted or cancelled
/// (from the node where it stopped).
pub fn resume_run(
    store: &RunStore,
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    run_id: &str,
    policy: ResumePolicy,
    sink: &ResumeSink,
    manual: bool,
) -> ResumeReport {
    let skipped = |reason: String| ResumeReport::Skipped {
        run_id: run_id.to_string(),
        reason,
    };
    let plan = match plan(store, run_id, policy) {
        Ok(plan) => plan,
        Err(reason) => {
            let _ = store.note_not_resumed(run_id, &reason);
            return skipped(reason);
        }
    };
    match store.claim_for_resume(run_id, manual) {
        Ok(true) => {}
        Ok(false) => return skipped("Another process already took this run.".into()),
        Err(err) => return skipped(err),
    }
    let tab = format!("resume:{run_id}");
    let tab_for_events = tab.clone();
    let sink = sink.clone();
    let started = engine.resume_run_in_tab(
        Some(tab),
        plan.run_id.clone(),
        plan.graph,
        backend,
        plan.checkpoint,
        move |ev| sink(&tab_for_events, ev),
    );
    match started {
        Ok(_) => ResumeReport::Started {
            run_id: run_id.to_string(),
        },
        Err(err) => {
            // The run was claimed but could not start: close it instead of leaving it `running`.
            crate::runstore::record_event(&EngineEvent::RunFinished {
                run_id: run_id.to_string(),
                outcome: RunOutcomeKind::Failed,
                total_iterations: 0,
                summary: format!("Could not resume the run: {err}"),
            });
            skipped(err)
        }
    }
}

/// Resume every interrupted run that can be continued under `policy`. Call it once at startup,
/// after the run history is open (opening it is what marks orphaned runs as interrupted).
pub fn resume_interrupted(
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    policy: ResumePolicy,
    sink: &ResumeSink,
) -> Vec<ResumeReport> {
    if policy == ResumePolicy::Off {
        return Vec::new();
    }
    crate::runstore::with_current(|store| {
        let candidates = match store.resumable_runs() {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!("Could not list interrupted runs: {err}");
                return Vec::new();
            }
        };
        candidates
            .into_iter()
            .map(|row| {
                resume_run(
                    store,
                    engine,
                    backend.clone(),
                    &row.run_id,
                    policy,
                    sink,
                    false,
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::types::{GraphNodeData, HumanDecision};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    fn node(kind: &str, config: Value) -> GraphNode {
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

    fn is_safe(kind: &str, config: Value) -> bool {
        repeat_safety(&node(kind, config)) == RepeatSafety::Repeatable
    }

    #[test]
    fn policy_parsing_and_defaults() {
        assert_eq!(ResumePolicy::parse("").unwrap(), ResumePolicy::Safe);
        assert_eq!(ResumePolicy::parse("SAFE").unwrap(), ResumePolicy::Safe);
        assert_eq!(ResumePolicy::parse("all").unwrap(), ResumePolicy::All);
        assert_eq!(ResumePolicy::parse("off").unwrap(), ResumePolicy::Off);
        assert!(ResumePolicy::parse("sometimes")
            .unwrap_err()
            .contains("LOORS_RESUME_RUNS"));
    }

    #[test]
    fn reads_and_model_calls_are_safe_to_repeat_and_effects_are_not() {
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
    fn every_workflow_node_declares_a_resume_policy() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../src/types/workflow-contract.json"))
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
    fn the_node_configuration_changes_the_classification() {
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
    fn resume_safe_overrides_the_kind() {
        assert!(is_safe("email", json!({"resumeSafe": true})));
        assert!(!is_safe("output", json!({"resumeSafe": false})));
    }

    fn store() -> (tempfile::TempDir, Arc<RunStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RunStore::open(&dir.path().join("loors.db")).unwrap());
        (dir, store)
    }

    fn graph(next_kind: &str, workspace: &std::path::Path) -> WorkflowGraph {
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
    fn store_interrupted(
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
        let ctx = super::super::types::ExecutionContext {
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
            schema_version: super::super::types::CHECKPOINT_SCHEMA_VERSION,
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
    fn a_plan_requires_a_consistent_checkpoint_and_graph() {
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
    fn the_policy_decides_whether_an_unsafe_node_is_repeated() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        let g = graph("notify", ws.path());
        store_interrupted(&store, "mail", &g, None);
        let refused =
            plan(&store, "mail", ResumePolicy::Safe).expect_err("unsafe node under `safe`");
        assert!(
            refused.contains("Needs a person") && refused.contains("notification"),
            "{refused}"
        );
        assert!(plan(&store, "mail", ResumePolicy::All).is_ok());
    }

    #[test]
    fn a_run_that_cannot_be_resumed_is_annotated_and_stays_interrupted() {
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
    fn only_one_process_can_claim_a_run_and_attempts_are_limited() {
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
    async fn an_interrupted_run_continues_from_its_checkpoint_without_repeating_finished_nodes() {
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
            !events.iter().any(
                |e| matches!(e, EngineEvent::NodeStatus { node_id, .. } if node_id == "input")
            ),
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
            kinds.contains(&"run_started".to_string())
                && kinds.contains(&"run_resumed".to_string()),
            "{kinds:?}"
        );
    }

    fn new_gate(run_id: &str, request_id: &str) -> crate::runstore::NewGate {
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

    async fn wait_for_status(store: &RunStore, run_id: &str, status: &str) {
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

    #[tokio::test]
    async fn a_gate_answered_while_the_process_was_down_is_applied_without_asking_again() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        store_interrupted(&store, "run-decided", &graph("human_gate", ws.path()), None);
        store.open_gate(&new_gate("run-decided", "req-1")).unwrap();
        assert!(store
            .decide_gate("req-1", true, Some("looks fine"), Some("api"), Some("ana"))
            .unwrap());

        let engine = EngineManager::default();
        let events: Arc<Mutex<Vec<EngineEvent>>> = Arc::default();
        let sink: ResumeSink = {
            let events = events.clone();
            Arc::new(move |_tab, ev| events.lock().unwrap().push(ev))
        };
        let reports = crate::runstore::with_store(store.clone(), async {
            resume_interrupted(&engine, RuntimeBackendKind::Cpu, ResumePolicy::Safe, &sink)
        })
        .await;
        assert_eq!(
            reports,
            [ResumeReport::Started {
                run_id: "run-decided".into()
            }]
        );
        wait_for_status(&store, "run-decided", "completed").await;

        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, EngineEvent::HumanGateWaiting { .. })),
            "an answered gate must not ask again"
        );
        let gate = store.get_gate("req-1").unwrap().unwrap();
        assert_eq!(
            (
                gate.status.as_str(),
                gate.outcome.as_deref(),
                gate.decided_by.as_deref()
            ),
            ("closed", Some("approved"), Some("ana"))
        );
    }

    #[tokio::test]
    async fn a_pending_gate_keeps_its_request_id_and_deadline_after_a_restart() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        store_interrupted(&store, "run-pending", &graph("human_gate", ws.path()), None);
        let before = store
            .open_gate(&new_gate("run-pending", "req-old"))
            .unwrap();

        let engine = EngineManager::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink: ResumeSink = {
            let (engine, asked) = (engine.clone(), asked.clone());
            Arc::new(move |tab, ev| {
                if let EngineEvent::HumanGateWaiting { request_id, .. } = &ev {
                    asked.lock().unwrap().push(request_id.clone());
                    let decision = HumanDecision {
                        request_id: request_id.clone(),
                        approved: false,
                        feedback: Some("no".into()),
                        ..Default::default()
                    };
                    let _ = engine.resolve_human_gate_for(Some(tab), decision);
                }
            })
        };
        crate::runstore::with_store(store.clone(), async {
            resume_interrupted(&engine, RuntimeBackendKind::Cpu, ResumePolicy::Safe, &sink)
        })
        .await;
        wait_for_status(&store, "run-pending", "completed").await;

        assert_eq!(
            *asked.lock().unwrap(),
            ["req-old"],
            "the earlier notification's code must stay valid"
        );
        let after = store.get_gate("req-old").unwrap().unwrap();
        assert_eq!(
            after.deadline_ms, before.deadline_ms,
            "the deadline is absolute, a restart does not extend it"
        );
        assert_eq!(
            (
                after.status.as_str(),
                after.outcome.as_deref(),
                after.approved
            ),
            ("closed", Some("rejected"), Some(false))
        );
    }

    #[tokio::test]
    async fn a_failed_run_is_replayed_from_the_node_where_it_stopped_only_when_a_person_asks() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        store_interrupted(&store, "run-failed", &graph("human_gate", ws.path()), None);
        rusqlite::Connection::open(store.path_for_tests())
            .unwrap()
            .execute(
                "UPDATE runs SET status = 'failed', summary = 'boom' WHERE run_id = 'run-failed'",
                [],
            )
            .unwrap();
        assert!(
            store.resumable_runs().unwrap().is_empty(),
            "failed runs are never resumed on their own"
        );

        let engine = EngineManager::default();
        let sink: ResumeSink = {
            let engine = engine.clone();
            Arc::new(move |tab, ev| {
                if let EngineEvent::HumanGateWaiting { request_id, .. } = &ev {
                    let decision = HumanDecision {
                        request_id: request_id.clone(),
                        approved: true,
                        ..Default::default()
                    };
                    let _ = engine.resolve_human_gate_for(Some(tab), decision);
                }
            })
        };
        let (automatic, manual) = crate::runstore::with_store(store.clone(), async {
            let automatic = resume_run(
                &store,
                &engine,
                RuntimeBackendKind::Cpu,
                "run-failed",
                ResumePolicy::Safe,
                &sink,
                false,
            );
            let manual = resume_run(
                &store,
                &engine,
                RuntimeBackendKind::Cpu,
                "run-failed",
                ResumePolicy::Safe,
                &sink,
                true,
            );
            (automatic, manual)
        })
        .await;
        assert!(
            matches!(automatic, ResumeReport::Skipped { .. }),
            "{automatic:?}"
        );
        assert_eq!(
            manual,
            ResumeReport::Started {
                run_id: "run-failed".into()
            }
        );
        wait_for_status(&store, "run-failed", "completed").await;
        assert_eq!(
            store
                .get_run("run-failed")
                .unwrap()
                .unwrap()
                .resume_attempts,
            1
        );
    }

    #[tokio::test]
    async fn a_gate_with_a_form_needs_valid_data_and_the_four_eyes_rule_keeps_the_starter_out() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "Invoice review",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{"workspace":ws.path(),"prompt":"inv-1"}}},
                {"id":"gate","data":{"kind":"human_gate","title":"Check","config":{
                    "message":"Check {{prompt}}","previewTemplate":"x","timeoutMinutes":5,"fourEyes":true,
                    "formSchema":"{\"type\":\"object\",\"required\":[\"total\"],\"properties\":{\"total\":{\"type\":\"number\",\"minimum\":0},\"note\":{\"type\":\"string\"}}}",
                    "formDefaults":"{\"total\": 100, \"note\": \"\"}"
                }}},
                {"id":"out","data":{"kind":"output","title":"Out","config":{"labelTemplate":"data={{gate_data}} diff={{gate_diff}} by={{gate_decided_by}}"}}}
            ],
            "edges":[
                {"id":"e1","source":"input","sourceHandle":"exec","target":"gate"},
                {"id":"e2","source":"gate","sourceHandle":"approved","target":"out"}
            ]
        })).unwrap();
        let engine = EngineManager::default();
        let events: Arc<Mutex<Vec<EngineEvent>>> = Arc::default();
        crate::runstore::with_store(store.clone(), async {
            let sink = events.clone();
            let run_id = engine
                .start_run_in_tab(
                    Some("t".into()),
                    graph,
                    RuntimeBackendKind::Cpu,
                    None,
                    move |ev| sink.lock().unwrap().push(ev),
                )
                .unwrap();
            crate::runstore::run_started_by(&run_id, "ana");
            let deadline = Instant::now() + Duration::from_secs(15);
            let (request_id, schema, initial, four_eyes) = loop {
                let found = events.lock().unwrap().iter().find_map(|e| match e {
                    EngineEvent::HumanGateWaiting {
                        request_id,
                        form_schema,
                        form_initial,
                        four_eyes,
                        ..
                    } => Some((
                        request_id.clone(),
                        form_schema.clone(),
                        form_initial.clone(),
                        *four_eyes,
                    )),
                    _ => None,
                });
                if let Some(found) = found {
                    break found;
                }
                assert!(Instant::now() < deadline, "the gate never opened");
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            assert!(schema.is_some() && four_eyes);
            assert_eq!(initial, Some(json!({"total": 100, "note": ""})));
            let decide = |who: &str, approved: bool, data: Option<Value>| {
                engine.resolve_human_gate_for(
                    Some("t"),
                    HumanDecision {
                        request_id: request_id.clone(),
                        approved,
                        decided_by: Some(who.into()),
                        channel: Some("api".into()),
                        data,
                        ..Default::default()
                    },
                )
            };
            let err = decide("ana", true, Some(json!({"total": 120}))).unwrap_err();
            assert!(err.contains("Four-eyes"), "{err}");
            let err = decide("bo", true, None).unwrap_err();
            assert!(err.contains("form"), "{err}");
            let err = decide("bo", true, Some(json!({"total": -5}))).unwrap_err();
            assert!(err.contains("not valid"), "{err}");
            decide("bo", true, Some(json!({"total": 120, "note": "checked"}))).unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                store.flush();
                if store.get_run(&run_id).unwrap().unwrap().status == "completed" {
                    break;
                }
                assert!(Instant::now() < deadline, "the run did not finish");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let summary = events
                .lock()
                .unwrap()
                .iter()
                .find_map(|e| match e {
                    EngineEvent::RunFinished { summary, .. } => Some(summary.clone()),
                    _ => None,
                })
                .unwrap();
            assert!(
                summary.contains(r#"data={"note":"checked","total":120}"#),
                "{summary}"
            );
            assert!(
                summary.contains(r#""total":{"from":100,"to":120}"#)
                    && summary.contains(r#""note":{"from":"","to":"checked"}"#),
                "{summary}"
            );
            assert!(summary.contains(" by=bo"), "{summary}");
            let stored = store.get_gate(&request_id).unwrap().unwrap();
            assert_eq!(
                stored.form_data,
                Some(json!({"total": 120, "note": "checked"}))
            );
            assert_eq!(stored.decided_by.as_deref(), Some("bo"));
            // A rejection needs no form.
        })
        .await;
    }

    #[tokio::test]
    async fn a_waiting_gate_reminds_then_escalates_once_each() {
        let (_db, store) = store();
        let ws = tempfile::tempdir().unwrap();
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "SLA",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{"workspace":ws.path(),"prompt":"x"}}},
                {"id":"gate","data":{"kind":"human_gate","title":"Check","config":{
                    "message":"Check it","previewTemplate":"x","timeoutMinutes":5,
                    "remindAfterMinutes":0.01,"escalateAfterMinutes":0.02
                }}},
                {"id":"out","data":{"kind":"output","title":"Out","config":{"label":"done"}}}
            ],
            "edges":[
                {"id":"e1","source":"input","sourceHandle":"exec","target":"gate"},
                {"id":"e2","source":"gate","sourceHandle":"approved","target":"out"}
            ]
        })).unwrap();
        let engine = EngineManager::default();
        let events: Arc<Mutex<Vec<EngineEvent>>> = Arc::default();
        crate::runstore::with_store(store.clone(), async {
            let sink = events.clone();
            let run_id = engine
                .start_run_in_tab(
                    Some("t".into()),
                    graph,
                    RuntimeBackendKind::Cpu,
                    None,
                    move |ev| sink.lock().unwrap().push(ev),
                )
                .unwrap();
            let stages = || {
                events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter_map(|e| match e {
                        EngineEvent::HumanGateSla { stage, .. } => Some(stage.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let deadline = Instant::now() + Duration::from_secs(20);
            while stages().len() < 2 {
                assert!(
                    Instant::now() < deadline,
                    "the SLA notices did not arrive: {:?}",
                    stages()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            assert_eq!(
                stages(),
                ["reminder", "escalated"],
                "each notice once, in order"
            );
            let request_id = events
                .lock()
                .unwrap()
                .iter()
                .find_map(|e| match e {
                    EngineEvent::HumanGateWaiting { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
                .unwrap();
            let gate = store.get_gate(&request_id).unwrap().unwrap();
            assert!(gate.reminded_ms.is_some() && gate.escalated_ms.is_some());
            // Already recorded: nobody (for example a restarted process) sends them again.
            assert!(!store.mark_gate_sla(&request_id, "reminder").unwrap());
            assert!(!store.mark_gate_sla(&request_id, "escalated").unwrap());
            engine
                .resolve_human_gate_for(
                    Some("t"),
                    HumanDecision {
                        request_id,
                        approved: true,
                        decided_by: Some("bo".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                store.flush();
                if store.get_run(&run_id).unwrap().unwrap().status == "completed" {
                    break;
                }
                assert!(Instant::now() < deadline, "the run did not finish");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
    }

    #[test]
    fn an_escalation_also_counts_as_the_reminder_and_only_pending_gates_take_notices() {
        let (_db, store) = store();
        store.record(&EngineEvent::RunStarted {
            run_id: "r".into(),
            workflow_name: "W".into(),
        });
        store
            .open_gate(&crate::runstore::NewGate {
                request_id: "g".into(),
                run_id: "r".into(),
                node_id: "n".into(),
                node_title: "T".into(),
                iteration: 0,
                message: String::new(),
                preview: String::new(),
                channels: vec![],
                timeout_ms: None,
                form_schema: None,
                form_initial: None,
                four_eyes: false,
                deadline_ms: Some(42),
            })
            .unwrap();
        assert_eq!(
            store.get_gate("g").unwrap().unwrap().deadline_ms,
            Some(42),
            "the caller's deadline wins"
        );
        assert!(store.mark_gate_sla("g", "escalated").unwrap());
        let gate = store.get_gate("g").unwrap().unwrap();
        assert!(gate.escalated_ms.is_some() && gate.reminded_ms.is_some());
        assert!(!store.mark_gate_sla("g", "reminder").unwrap());
        store.decide_gate("g", true, None, None, None).unwrap();
        assert!(!store.mark_gate_sla("nope", "reminder").unwrap());
    }
}
