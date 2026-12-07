#![allow(unused_imports)]

use super::*;
use crate::engine::types::{GraphNodeData, HumanDecision};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[tokio::test]
pub(super) async fn a_gate_answered_while_the_process_was_down_is_applied_without_asking_again() {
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
pub(super) async fn a_pending_gate_keeps_its_request_id_and_deadline_after_a_restart() {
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
pub(super) async fn a_failed_run_is_replayed_from_the_node_where_it_stopped_only_when_a_person_asks(
) {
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
pub(super) async fn a_gate_with_a_form_needs_valid_data_and_the_four_eyes_rule_keeps_the_starter_out(
) {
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
pub(super) async fn a_waiting_gate_reminds_then_escalates_once_each() {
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
pub(super) fn an_escalation_also_counts_as_the_reminder_and_only_pending_gates_take_notices() {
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
