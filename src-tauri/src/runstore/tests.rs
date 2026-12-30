use super::maintenance::{migrate, prune};
use super::*;
use crate::engine::types::{EngineEvent, RunCheckpoint};
use crate::engine::types::{LogStreamKind, NodeStatusKind, RunOutcomeKind};
use rusqlite::params;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn store() -> (tempfile::TempDir, RunStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(&dir.path().join("loors.db")).unwrap();
    (dir, store)
}

fn started(id: &str) -> EngineEvent {
    EngineEvent::RunStarted {
        run_id: id.into(),
        workflow_name: "Invoices".into(),
    }
}

fn finished(id: &str, outcome: RunOutcomeKind) -> EngineEvent {
    EngineEvent::RunFinished {
        run_id: id.into(),
        outcome,
        total_iterations: 3,
        summary: "done".into(),
    }
}

#[test]
fn records_a_run_from_start_to_finish() {
    let (_dir, store) = store();
    store.record(&started("run-1"));
    store.record(&EngineEvent::NodeStatus {
        run_id: "run-1".into(),
        node_id: "n1".into(),
        status: NodeStatusKind::Running,
        iteration: 1,
        message: None,
    });
    store.record(&finished("run-1", RunOutcomeKind::Completed));
    store.flush();

    let run = store.get_run("run-1").unwrap().unwrap();
    assert_eq!(run.workflow_name, "Invoices");
    assert_eq!(run.status, "completed");
    assert_eq!(run.total_iterations, 3);
    assert!(run.finished_at_ms.is_some());

    let events = store.run_events("run-1", 0, 100).unwrap();
    let kinds: Vec<_> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["run_started", "node_status", "run_finished"]);
    assert_eq!(events[1]["nodeId"], "n1");
    assert_eq!(events[2]["seq"], 3);
    assert_eq!(store.run_events("run-1", 2, 100).unwrap().len(), 1);
}

#[test]
fn gate_waiting_changes_status_and_resolution_restores_it() {
    let (_dir, store) = store();
    store.record(&started("run-g"));
    store.record(&EngineEvent::HumanGateWaiting {
        request_id: "req".into(),
        run_id: "run-g".into(),
        node_id: "gate".into(),
        node_title: "Review".into(),
        iteration: 1,
        message: "ok?".into(),
        git_diff: String::new(),
        external_channels: vec![],
        form_schema: None,
        form_initial: None,
        four_eyes: false,
    });
    store.flush();
    assert_eq!(
        store.get_run("run-g").unwrap().unwrap().status,
        "waiting_human"
    );
    store.record(&EngineEvent::HumanGateResolved {
        request_id: "req".into(),
        run_id: "run-g".into(),
    });
    store.flush();
    assert_eq!(store.get_run("run-g").unwrap().unwrap().status, "running");
}

#[test]
fn lists_newest_first_filters_by_status_and_pages() {
    let (_dir, store) = store();
    for (i, outcome) in [
        RunOutcomeKind::Completed,
        RunOutcomeKind::Failed,
        RunOutcomeKind::Completed,
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("run-{i}");
        store.record(&started(&id));
        store.record(&finished(&id, outcome));
        store.flush();
        std::thread::sleep(Duration::from_millis(3));
    }
    let all = store.list_runs(10, 0, None).unwrap();
    assert_eq!(
        all.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(),
        ["run-2", "run-1", "run-0"]
    );
    let failed = store.list_runs(10, 0, Some("failed")).unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].run_id, "run-1");
    assert_eq!(store.list_runs(1, 1, None).unwrap()[0].run_id, "run-1");
}

#[test]
fn long_fields_are_truncated_and_events_without_a_run_are_ignored() {
    let (_dir, store) = store();
    store.record(&started("run-t"));
    store.record(&EngineEvent::NodeLog {
        run_id: "run-t".into(),
        node_id: "n".into(),
        node_title: "N".into(),
        iteration: 1,
        stream: LogStreamKind::Stdout,
        text: "x".repeat(MAX_FIELD_CHARS * 2),
    });
    store.record(&EngineEvent::ModelState {
        loaded: true,
        model_name: None,
        context_size: None,
        cloud: false,
    });
    store.flush();
    let events = store.run_events("run-t", 0, 10).unwrap();
    assert_eq!(events.len(), 2);
    let text = events[1]["event"]["text"].as_str().unwrap();
    assert!(text.ends_with("[truncated]") && text.chars().count() < MAX_FIELD_CHARS + 20);
}

#[test]
fn runs_of_a_dead_process_are_marked_interrupted_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loors.db");
    let mut other = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
        .args(if cfg!(windows) {
            &["-n", "60", "127.0.0.1"][..]
        } else {
            &["60"][..]
        })
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    {
        let conn = open_rw(&path).unwrap();
        migrate(&conn).unwrap();
        // A pid that cannot belong to a live process.
        conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES ('ghost', 'W', 'running', ?1, 4294967290)",
                params![now_ms() as i64],
            )
            .unwrap();
        // In a container the process that was killed and the new one have the same number.
        for (run, pid) in [("same-number", std::process::id()), ("alive", other.id())] {
            conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms, owner_pid) VALUES (?1, 'W', 'running', ?2, ?3)",
                params![run, now_ms() as i64, pid as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trigger_events (id, service_id, status, created_ms, next_attempt_ms, owner_pid, graph) VALUES (?1, 'svc', 'dispatching', 1, 1, ?2, '{}')",
                params![run, pid as i64],
            )
            .unwrap();
        }
    }
    let opened = RunStore::open(&path);
    let _ = other.kill();
    let _ = other.wait();
    let store = opened.unwrap();
    let ghost = store.get_run("ghost").unwrap().unwrap();
    assert_eq!(ghost.status, "interrupted");
    assert!(ghost.finished_at_ms.is_some());
    let status = |run: &str| store.get_run(run).unwrap().unwrap().status;
    assert_eq!(status("same-number"), "interrupted");
    assert_eq!(status("alive"), "running");
    let event = |id: &str| store.get_trigger_event(id).unwrap().unwrap().status;
    assert_eq!(event("same-number"), "queued");
    assert_eq!(event("alive"), "dispatching");
}

#[test]
fn several_processes_may_create_the_history_at_once() {
    for _ in 0..10 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loors.db");
        let start = std::sync::Barrier::new(6);
        std::thread::scope(|scope| {
            let opening: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        migrate(&open_rw(&path)?)
                    })
                })
                .collect();
            for one in opening {
                one.join().unwrap().unwrap();
            }
        });
    }
}

#[test]
fn old_finished_runs_are_pruned_but_active_ones_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loors.db");
    let conn = open_rw(&path).unwrap();
    migrate(&conn).unwrap();
    for (id, status) in [("old-done", "completed"), ("old-active", "running")] {
        conn.execute(
                "INSERT INTO runs (run_id, workflow_name, status, started_at_ms) VALUES (?1, 'W', ?2, 1000)",
                params![id, status],
            )
            .unwrap();
        conn.execute("INSERT INTO run_events (run_id, seq, ts_ms, kind, payload) VALUES (?1, 1, 1000, 'run_started', '{}')", params![id]).unwrap();
    }
    prune(&conn, 30);
    let ids: Vec<String> = conn
        .prepare("SELECT run_id FROM runs")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(ids, ["old-active"]);
    let events: i64 = conn
        .query_row("SELECT COUNT(*) FROM run_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(events, 1, "events of pruned runs go with them");
}

fn checkpoint_json(run_id: &str, step: u32, next: &str) -> String {
    RunCheckpoint {
        schema_version: crate::engine::types::CHECKPOINT_SCHEMA_VERSION,
        run_id: run_id.into(),
        graph_hash: "h".into(),
        next_node: Some(next.into()),
        steps: step,
        elapsed_ms: 10,
        llm_budget_remaining: None,
        ctx: Default::default(),
    }
    .to_json()
    .unwrap()
}

#[test]
fn a_failed_run_keeps_its_latest_checkpoint_and_a_completed_one_drops_it() {
    let (_dir, store) = store();
    for (id, outcome) in [
        ("bad", RunOutcomeKind::Failed),
        ("good", RunOutcomeKind::Completed),
    ] {
        store.record(&started(id));
        store.record_graph(id, "hash", "{\"nodes\":[]}".into());
        store.record_checkpoint(id, 1, Some("a"), checkpoint_json(id, 1, "a"));
        store.record_checkpoint(id, 2, Some("b"), checkpoint_json(id, 2, "b"));
        store.record(&finished(id, outcome));
    }
    store.flush();
    let kept = store.latest_checkpoint("bad").unwrap().unwrap();
    assert_eq!(
        (kept.steps, kept.next_node.as_deref()),
        (2, Some("b")),
        "resume from the node that failed"
    );
    assert!(store.latest_checkpoint("good").unwrap().is_none());
    assert_eq!(store.run_graph("bad").unwrap().unwrap().0, "hash");
}

#[test]
fn a_newer_checkpoint_replaces_the_previous_one() {
    let (_dir, store) = store();
    store.record(&started("run-c"));
    store.flush();
    store.record_checkpoint("run-c", 1, Some("a"), checkpoint_json("run-c", 1, "a"));
    store.flush();
    assert_eq!(store.latest_checkpoint("run-c").unwrap().unwrap().steps, 1);
    store.record_checkpoint("run-c", 5, Some("e"), checkpoint_json("run-c", 5, "e"));
    store.flush();
    let cp = store.latest_checkpoint("run-c").unwrap().unwrap();
    assert_eq!((cp.steps, cp.next_node.as_deref()), (5, Some("e")));
}

#[test]
fn a_checkpoint_that_arrives_before_its_run_row_is_written_later() {
    let (_dir, store) = store();
    // The pending map is filled directly, as when the writer lags behind the engine.
    store.pending.lock().unwrap().insert(
        "late".into(),
        PendingCheckpoint {
            step: 3,
            next_node: Some("n".into()),
            payload: checkpoint_json("late", 3, "n"),
        },
    );
    store.flush();
    assert!(store.latest_checkpoint("late").unwrap().is_none());
    store.record(&started("late"));
    store.flush();
    assert_eq!(store.latest_checkpoint("late").unwrap().unwrap().steps, 3);
}

#[test]
fn oversized_checkpoints_are_skipped_without_failing() {
    let (_dir, store) = store();
    store.record(&started("run-big"));
    store.record_checkpoint("run-big", 1, None, "x".repeat(MAX_CHECKPOINT_BYTES + 1));
    store.flush();
    assert!(store.latest_checkpoint("run-big").unwrap().is_none());
}

#[test]
fn a_v1_database_is_upgraded_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loors.db");
    {
        let conn = open_rw(&path).unwrap();
        conn.execute_batch(
                "CREATE TABLE runs (run_id TEXT PRIMARY KEY, workflow_name TEXT NOT NULL, status TEXT NOT NULL, started_at_ms INTEGER NOT NULL, finished_at_ms INTEGER, summary TEXT NOT NULL DEFAULT '', total_iterations INTEGER NOT NULL DEFAULT 0, owner_pid INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE run_events (run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE, seq INTEGER NOT NULL, ts_ms INTEGER NOT NULL, kind TEXT NOT NULL, node_id TEXT, payload TEXT NOT NULL, PRIMARY KEY (run_id, seq)) WITHOUT ROWID;
                 INSERT INTO runs (run_id, workflow_name, status, started_at_ms, finished_at_ms) VALUES ('old', 'W', 'completed', strftime('%s','now') * 1000, strftime('%s','now') * 1000);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
    }
    let store = RunStore::open(&path).unwrap();
    assert_eq!(store.get_run("old").unwrap().unwrap().status, "completed");
    store.record(&started("new"));
    store.record_checkpoint("new", 1, None, checkpoint_json("new", 1, "a"));
    store.flush();
    assert!(store.latest_checkpoint("new").unwrap().is_some());
}

fn gate(run_id: &str, node: &str, request_id: &str, timeout_ms: Option<u64>) -> NewGate {
    NewGate {
        request_id: request_id.into(),
        run_id: run_id.into(),
        node_id: node.into(),
        node_title: "Review".into(),
        iteration: 2,
        message: "Approve?".into(),
        preview: "diff".into(),
        channels: vec!["email".into()],
        timeout_ms,
        form_schema: None,
        form_initial: None,
        four_eyes: false,
        deadline_ms: None,
    }
}

#[test]
fn a_gate_is_stored_answered_once_and_closed() {
    let (_dir, store) = store();
    store.record(&started("r1"));
    let opened = store
        .open_gate(&gate("r1", "n1", "g1", Some(60_000)))
        .unwrap();
    assert_eq!(
        (
            opened.status.as_str(),
            opened.iteration,
            opened.channels.clone()
        ),
        ("pending", 2, vec!["email".to_string()])
    );
    assert_eq!(opened.deadline_ms, Some(opened.created_ms + 60_000));
    assert_eq!(store.pending_gates().unwrap().len(), 1);

    assert!(store
        .decide_gate("g1", true, Some("ok"), Some("api"), Some("ana"))
        .unwrap());
    assert!(
        !store.decide_gate("g1", false, None, None, None).unwrap(),
        "the first answer wins"
    );
    let decided = store.get_gate("g1").unwrap().unwrap();
    assert_eq!(
        (
            decided.status.as_str(),
            decided.approved,
            decided.decided_by.as_deref()
        ),
        ("decided", Some(true), Some("ana"))
    );
    assert!(store.pending_gates().unwrap().is_empty());

    store.close_gate("g1", "approved").unwrap();
    let closed = store.get_gate("g1").unwrap().unwrap();
    assert_eq!(
        (closed.status.as_str(), closed.outcome.as_deref()),
        ("closed", Some("approved"))
    );
}

#[test]
fn reopening_a_gate_returns_the_stored_one_until_it_is_closed() {
    let (_dir, store) = store();
    store.record(&started("r1"));
    let first = store
        .open_gate(&gate("r1", "n1", "g1", Some(60_000)))
        .unwrap();
    let again = store
        .open_gate(&gate("r1", "n1", "g-other", Some(999_000)))
        .unwrap();
    assert_eq!(
        (again.request_id.as_str(), again.deadline_ms),
        ("g1", first.deadline_ms)
    );
    // Another node, or another run, has its own gate.
    assert_eq!(
        store
            .open_gate(&gate("r1", "n2", "g2", None))
            .unwrap()
            .request_id,
        "g2"
    );
    store.close_gate("g1", "approved").unwrap();
    // Once consumed, the same node (a later loop iteration) gets a new gate.
    assert_eq!(
        store
            .open_gate(&gate("r1", "n1", "g3", None))
            .unwrap()
            .request_id,
        "g3"
    );
}

#[test]
fn gates_of_finished_runs_are_not_listed_as_pending() {
    let (_dir, store) = store();
    store.record(&started("r1"));
    store.open_gate(&gate("r1", "n1", "g1", None)).unwrap();
    assert_eq!(store.pending_gates().unwrap().len(), 1);
    store.record(&finished("r1", RunOutcomeKind::Cancelled));
    store.flush();
    assert!(store.pending_gates().unwrap().is_empty());
}

fn event(store: &RunStore, service: &str, key: Option<&str>, max_attempts: u32) -> String {
    let queued = store
        .enqueue_trigger_event(service, "webhook", key, "{\"name\":\"wf\"}", max_attempts)
        .unwrap();
    assert!(!queued.duplicate);
    queued.id
}

fn run_event_to(store: &RunStore, id: &str, run_id: &str, outcome: RunOutcomeKind) {
    store.record(&started(run_id));
    store.flush();
    store.trigger_event_started(id, run_id).unwrap();
    store.record(&finished(run_id, outcome));
    store.flush();
}

#[test]
fn an_event_with_a_known_idempotency_key_is_a_duplicate() {
    let (_dir, store) = store();
    let id = event(&store, "svc", Some("order-1"), 1);
    let again = store
        .enqueue_trigger_event("svc", "webhook", Some("order-1"), "{}", 1)
        .unwrap();
    assert_eq!(
        again,
        EnqueuedEvent {
            id,
            duplicate: true
        }
    );
    // Same key on another service, or no key at all, is a new event.
    assert!(
        !store
            .enqueue_trigger_event("other", "webhook", Some("order-1"), "{}", 1)
            .unwrap()
            .duplicate
    );
    assert!(
        !store
            .enqueue_trigger_event("svc", "webhook", None, "{}", 1)
            .unwrap()
            .duplicate
    );
    assert!(
        !store
            .enqueue_trigger_event("svc", "webhook", None, "{}", 1)
            .unwrap()
            .duplicate
    );
}

#[test]
fn a_completed_run_finishes_its_event_and_releases_the_payload() {
    let (_dir, store) = store();
    let id = event(&store, "svc", None, 1);
    run_event_to(&store, &id, "r1", RunOutcomeKind::Completed);
    let row = store.get_trigger_event(&id).unwrap().unwrap();
    assert_eq!(
        (
            row.status.as_str(),
            row.attempts,
            row.run_id.as_deref(),
            row.payload_bytes
        ),
        ("done", 1, Some("r1"), 0)
    );
}

#[test]
fn a_failed_run_is_retried_until_its_attempts_run_out_and_then_goes_to_the_dead_letter_queue() {
    let (_dir, store) = store();
    let id = event(&store, "svc", None, 2);
    run_event_to(&store, &id, "r1", RunOutcomeKind::Failed);
    let first = store.get_trigger_event(&id).unwrap().unwrap();
    assert_eq!((first.status.as_str(), first.attempts), ("queued", 1));
    assert!(
        first.next_attempt_ms > now_ms() + 20_000,
        "retries wait before running again"
    );
    assert!(
        store
            .claim_due_trigger_events("svc", 10)
            .unwrap()
            .is_empty(),
        "not due yet"
    );

    // Make it due and take it, as the dispatcher would.
    open_rw(&store.path)
        .unwrap()
        .execute("UPDATE trigger_events SET next_attempt_ms = 0", [])
        .unwrap();
    let claimed = store.claim_due_trigger_events("svc", 10).unwrap();
    assert_eq!(claimed.len(), 1);
    assert!(
        store
            .claim_due_trigger_events("svc", 10)
            .unwrap()
            .is_empty(),
        "a claimed event is not handed out twice"
    );
    run_event_to(&store, &claimed[0].id, "r2", RunOutcomeKind::Exhausted);
    let last = store.get_trigger_event(&id).unwrap().unwrap();
    assert_eq!(
        (last.status.as_str(), last.attempts, last.run_id.as_deref()),
        ("dead", 2, Some("r2"))
    );

    assert!(store.retry_trigger_event(&id).unwrap());
    assert_eq!(store.get_trigger_event(&id).unwrap().unwrap().attempts, 0);
    assert_eq!(store.claim_due_trigger_events("svc", 10).unwrap().len(), 1);
    assert!(
        !store.retry_trigger_event(&id).unwrap(),
        "only dead or skipped events can be retried"
    );
}

#[test]
fn a_dead_event_can_be_discarded_and_events_can_be_filtered() {
    let (_dir, store) = store();
    let a = event(&store, "svc-a", None, 1);
    event(&store, "svc-b", None, 1);
    run_event_to(&store, &a, "r1", RunOutcomeKind::Failed);
    assert_eq!(
        store
            .list_trigger_events(Some("svc-a"), Some("dead"), 10, 0)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store.list_trigger_events(None, None, 10, 0).unwrap().len(),
        2
    );
    assert!(store.discard_trigger_event(&a).unwrap());
    assert_eq!(
        store.get_trigger_event(&a).unwrap().unwrap().status,
        "discarded"
    );
    assert!(store
        .list_trigger_events(None, Some("dead"), 10, 0)
        .unwrap()
        .is_empty());
}

#[test]
fn startup_requeues_unstarted_events_and_parks_those_whose_run_was_interrupted() {
    let (_dir, store) = store();
    let lost = event(&store, "svc", None, 1);
    let interrupted = event(&store, "svc", None, 1);
    store.record(&started("r-int"));
    store.flush();
    store.trigger_event_started(&interrupted, "r-int").unwrap();
    let conn = open_rw(&store.path).unwrap();
    // The process that was handing `lost` to the engine is gone; the run of the other one stopped.
    conn.execute(
        "UPDATE trigger_events SET owner_pid = 4000000 WHERE id = ?1",
        params![lost],
    )
    .unwrap();
    conn.execute(
        "UPDATE runs SET status = 'interrupted' WHERE run_id = 'r-int'",
        [],
    )
    .unwrap();

    assert_eq!(store.recover_trigger_events().unwrap(), (1, 1));
    assert_eq!(
        store.get_trigger_event(&lost).unwrap().unwrap().status,
        "queued"
    );
    let parked = store.get_trigger_event(&interrupted).unwrap().unwrap();
    assert_eq!(parked.status, "dead");
    assert!(parked.last_error.unwrap().contains("interrupted"));
}

fn named_run(store: &RunStore, run_id: &str, workflow: &str) {
    store.record(&EngineEvent::RunStarted {
        run_id: run_id.into(),
        workflow_name: workflow.into(),
    });
    store.flush();
}

fn spend(store: &RunStore, run_id: &str, node: &str, cost_microusd: u64) {
    store.record_usage(UsageRecord {
        run_id: run_id.into(),
        node_id: node.into(),
        model: "gpt-4o-mini".into(),
        prompt_tokens: 1000,
        completion_tokens: 200,
        cost_microusd,
        ts_ms: now_ms(),
    });
    store.flush();
}

#[test]
fn periods_start_at_utc_midnight_and_the_first_of_the_month() {
    // 2024-03-15 12:00:00 UTC
    let now = 1_710_504_000_000;
    assert_eq!(period_start_ms("day", now), 1_710_460_800_000);
    assert_eq!(period_start_ms("month", now), 1_709_251_200_000);
    assert_eq!(period_start_ms("total", now), 0);
    // The first of the month is its own start, and a leap day belongs to February.
    assert_eq!(
        period_start_ms("month", 1_709_251_200_000),
        1_709_251_200_000
    );
    assert_eq!(
        period_start_ms("month", 1_709_164_800_000),
        1_706_745_600_000
    );
}

#[test]
fn usage_is_summed_per_run_node_and_group() {
    let (_dir, store) = store();
    named_run(&store, "r1", "invoices");
    named_run(&store, "r2", "reports");
    spend(&store, "r1", "a", 1_000);
    spend(&store, "r1", "a", 2_000);
    spend(&store, "r1", "b", 500);
    spend(&store, "r2", "a", 700);
    let usage = store.run_usage("r1").unwrap();
    assert_eq!(
        (
            usage["calls"].as_i64(),
            usage["costMicrousd"].as_i64(),
            usage["promptTokens"].as_i64()
        ),
        (Some(3), Some(3_500), Some(3_000))
    );
    assert_eq!(usage["breakdown"].as_array().unwrap().len(), 2);
    let by_workflow = store.usage_summary(0, u64::MAX, "workflow").unwrap();
    assert_eq!(
        by_workflow
            .iter()
            .map(|g| (
                g["key"].as_str().unwrap(),
                g["costMicrousd"].as_i64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [("invoices", 3_500), ("reports", 700)]
    );
    assert_eq!(
        store.usage_summary(0, u64::MAX, "model").unwrap()[0]["calls"],
        json!(4)
    );
    assert!(store.usage_summary(0, u64::MAX, "nonsense").is_err());
}

#[test]
fn a_budget_refuses_new_calls_once_its_limit_is_spent_and_only_for_its_scope() {
    let (_dir, store) = store();
    named_run(&store, "r1", "invoices");
    named_run(&store, "r2", "reports");
    store
        .set_budget("workflow:invoices", "day", 5_000, 80)
        .unwrap();
    assert!(store.check_budgets("r1").is_ok());
    spend(&store, "r1", "a", 4_000);
    assert!(
        store.check_budgets("r1").is_ok(),
        "80% alerts but does not stop the run"
    );
    let listed = store.list_budgets().unwrap();
    assert_eq!(
        (
            listed[0].spent_microusd,
            listed[0].alerting,
            listed[0].exceeded
        ),
        (4_000, true, false)
    );
    spend(&store, "r1", "a", 1_000);
    let refused = store.check_budgets("r1").unwrap_err();
    assert!(refused.contains("workflow:invoices"), "{refused}");
    assert!(
        store.check_budgets("r2").is_ok(),
        "another workflow is not covered"
    );

    // A global budget covers every workflow, and removing a budget lifts the limit.
    let global = store.set_budget("global", "month", 1_000, 50).unwrap();
    assert!(
        store.check_budgets("r2").is_err(),
        "spend of the other workflow counts towards the global budget"
    );
    assert!(store.delete_budget(global).unwrap());
    assert!(store.check_budgets("r2").is_ok());
}

#[test]
fn budget_definitions_are_validated_and_replaced_per_scope_and_period() {
    let (_dir, store) = store();
    assert!(store.set_budget("team", "day", 1, 80).is_err());
    assert!(store.set_budget("global", "week", 1, 80).is_err());
    assert!(store.set_budget("global", "day", 0, 80).is_err());
    let first = store.set_budget("global", "day", 1_000, 80).unwrap();
    assert_eq!(store.set_budget("global", "day", 9_000, 90).unwrap(), first);
    let rows = store.list_budgets().unwrap();
    assert_eq!(
        (rows.len(), rows[0].limit_microusd, rows[0].alert_pct),
        (1, 9_000, 90)
    );
}

#[tokio::test]
async fn model_calls_inside_a_run_scope_are_attributed_to_that_run_and_node() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(RunStore::open(&dir.path().join("loors.db")).unwrap());
    named_run(&store, "run-x", "wf");
    with_store(store.clone(), async {
        with_run_scope("run-x".into(), async {
            set_current_node("node-7");
            crate::inference::record_inference_usage("gpt-4o-mini", 10_000, 2_000);
        })
        .await;
        // Outside a run nothing is attributed.
        crate::inference::record_inference_usage("gpt-4o-mini", 10_000, 2_000);
    })
    .await;
    let usage = store.run_usage("run-x").unwrap();
    assert_eq!(usage["calls"], json!(1));
    assert_eq!(usage["breakdown"][0]["nodeId"], json!("node-7"));
    assert!(usage["costMicrousd"].as_i64().unwrap() >= 2_700);
}

#[test]
fn a_newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loors.db");
    let conn = open_rw(&path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(conn);
    assert!(RunStore::open(&path).unwrap_err().contains("newer Loors"));
}

#[test]
fn a_run_end_is_kept_when_another_connection_is_writing() {
    let (dir, store) = store();
    store.record(&started("run-busy"));
    store.flush();
    let mut other = open_rw(&dir.path().join("loors.db")).unwrap();
    let tx = other
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "INSERT INTO run_meta (run_id, started_by) VALUES ('x', 'y')",
        [],
    )
    .unwrap();
    store.record(&finished("run-busy", RunOutcomeKind::Completed));
    // Long enough for the writer to reach the database while it is taken.
    std::thread::sleep(Duration::from_millis(400));
    tx.commit().unwrap();
    store.flush();
    assert_eq!(
        store.get_run("run-busy").unwrap().unwrap().status,
        "completed"
    );
    assert_eq!(store.run_events("run-busy", 0, 10).unwrap().len(), 2);
}

#[test]
fn simultaneous_events_with_one_key_are_stored_once_and_the_rest_are_duplicates() {
    let (_dir, store) = store();
    for round in 0..20 {
        let key = format!("order-{round}");
        let barrier = std::sync::Barrier::new(8);
        let results: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        store.enqueue_trigger_event("svc", "webhook", Some(&key), "{}", 1)
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let events: Vec<_> = results
            .into_iter()
            .map(|r| r.expect("a repeated key is a duplicate, not a failure"))
            .collect();
        assert_eq!(events.iter().filter(|e| !e.duplicate).count(), 1);
        assert!(events.iter().all(|e| e.id == events[0].id));
    }
}
