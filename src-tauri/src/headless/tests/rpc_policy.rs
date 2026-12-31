//! What each role may do, approval links and artifacts.

use super::*;
use crate::engine::types::EngineEvent;
use crate::gateway::{ParsedRequest, Reply};
use crate::headless::http::request_origin_allowed;

#[test]
pub(super) fn rpc_policy_rejects_unlisted_and_mutating_methods() {
    assert!(RpcAccess::ReadOnly.allows("ping_engine"));
    assert!(!RpcAccess::ReadOnly.allows("start_workflow"));
    assert!(!RpcAccess::Execute.allows("start_workflow"));
    assert!(!RpcAccess::Execute.allows("run_agent_turn"));
    assert!(!RpcAccess::Execute.allows("send_agent_instruction"));
    assert!(!RpcAccess::Execute.allows("resolve_agent_permission"));
    // Steering is a prompt to the agent: full access, like starting a turn.
    assert!(!RpcAccess::Execute.allows("steer_agent_turn"));
    assert!(!RpcAccess::Execute.allows("unsteer_agent_turn"));
    assert!(!RpcAccess::Execute.allows("attach_agent_turn"));
    assert!(!RpcAccess::Execute.allows("wait_agent_turn"));
    assert!(RpcAccess::Execute.allows("stop_workflow"));
    for cmd in [
        "install_runtime",
        "delete_local_model",
        "save_mcp_servers",
        "unknown",
    ] {
        assert!(!RpcAccess::Execute.allows(cmd));
        assert!(!RpcAccess::ReadOnly.allows(cmd));
    }
    // It reads whatever folder the caller names.
    assert!(!RpcAccess::Deploy.allows("list_custom_nodes"));
    assert!(RpcAccess::Full.allows("install_runtime"));
    assert!(!RpcAccess::Execute.allows("resume_run"));
}

#[test]
pub(super) fn approver_role_can_only_review_and_decide_gates() {
    assert_eq!(RpcAccess::parse("approver"), Ok(RpcAccess::Approver));
    for cmd in [
        "list_pending_gates",
        "resolve_human_gate",
        "ping_engine",
        "list_runs",
        "get_run",
        "get_run_events",
    ] {
        assert!(RpcAccess::Approver.allows(cmd), "{cmd}");
    }
    for cmd in [
        "start_workflow",
        "stop_workflow",
        "run_agent_turn",
        "install_runtime",
        "resume_run",
    ] {
        assert!(!RpcAccess::Approver.allows(cmd), "{cmd}");
    }
    // Read-only tokens must not be able to decide gates.
    assert!(!RpcAccess::ReadOnly.allows("resolve_human_gate"));
    assert!(!RpcAccess::ReadOnly.allows("list_pending_gates"));
    assert!(!RpcAccess::ReadOnly.allows("list_runs"));
    // A global ceiling of `approver` caps higher roles down to it.
    assert_eq!(
        RpcAccess::Full.cap(RpcAccess::Approver),
        RpcAccess::Approver
    );
    assert!(!RpcAccess::Full
        .cap(RpcAccess::Approver)
        .allows("start_workflow"));
}

#[test]
pub(super) fn artifact_urls_are_split_decoded_and_limited_to_readers_of_the_history() {
    assert_eq!(
        artifact_path("/api/runs/run-1/artifacts/a%20b.csv"),
        Some(("run-1".into(), "a b.csv".into()))
    );
    assert_eq!(
        artifact_path("/api/runs/run-1/artifacts/..%2Fsecret"),
        Some(("run-1".into(), "../secret".into()))
    );
    assert_eq!(artifact_path("/api/runs/run-1/artifacts/bad%0Aname"), None);
    assert_eq!(artifact_path("/api/runs/run-1/artifacts/%zz"), None);
    assert_eq!(artifact_path("/api/runs/run-1"), None);
    // The decoded traversal is still refused where the file is opened.
    assert!(crate::engine::artifacts::open(
        &crate::engine::artifacts::base(),
        "run-1",
        "../secret"
    )
    .is_none());
    assert!(
        RpcAccess::Approver.allows("list_run_artifacts")
            && RpcAccess::Operator.allows("list_run_artifacts")
    );
    assert!(!RpcAccess::ReadOnly.allows("list_run_artifacts"));
}

#[test]
pub(super) fn operator_role_launches_only_published_workflows_and_decides_gates() {
    assert_eq!(RpcAccess::parse("operator"), Ok(RpcAccess::Operator));
    for cmd in [
        "list_published_workflows",
        "launch_published_workflow",
        "list_pending_gates",
        "resolve_human_gate",
        "list_runs",
        "get_run",
    ] {
        assert!(RpcAccess::Operator.allows(cmd), "{cmd}");
    }
    for cmd in [
        "start_workflow",
        "stop_workflow",
        "save_workflow_to_library",
        "load_workflow_from_library",
        "run_agent_turn",
        "resume_run",
    ] {
        assert!(!RpcAccess::Operator.allows(cmd), "{cmd}");
    }
    // Lower roles cannot launch; higher ones keep what they had.
    assert!(!RpcAccess::Approver.allows("launch_published_workflow"));
    assert!(!RpcAccess::ReadOnly.allows("list_published_workflows"));
    assert!(
        RpcAccess::ReadOnly.allows("whoami") && RpcAccess::Operator.allows("whoami"),
        "every role may ask who it is"
    );
    assert!(
        RpcAccess::Execute.allows("launch_published_workflow")
            && RpcAccess::Full.allows("launch_published_workflow")
    );
    assert_eq!(
        RpcAccess::Full.cap(RpcAccess::Operator),
        RpcAccess::Operator
    );
    assert_eq!(
        RpcAccess::Execute.cap(RpcAccess::Approver),
        RpcAccess::Approver
    );
}

#[tokio::test]
pub(super) async fn a_stored_gate_can_be_listed_and_answered_without_its_run_being_live() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    store.record(&EngineEvent::RunStarted {
        run_id: "run-1".into(),
        workflow_name: "wf".into(),
    });
    store
        .open_gate(&crate::runstore::NewGate {
            request_id: "req-db".into(),
            run_id: "run-1".into(),
            node_id: "n1".into(),
            node_title: "Review".into(),
            iteration: 1,
            message: "ok?".into(),
            preview: "diff".into(),
            channels: vec![],
            timeout_ms: None,
            form_schema: None,
            form_initial: None,
            four_eyes: false,
            deadline_ms: None,
        })
        .unwrap();
    let state = HeadlessState::new_local();
    crate::runstore::with_store(store.clone(), async {
            let listed = dispatch_rpc(state.clone(), "list_pending_gates", json!({})).await.unwrap();
            assert_eq!(listed[0]["request_id"], json!("req-db"));
            assert_eq!(listed[0]["stored"], json!(true));

            let args = json!({ "decision": { "request_id": "req-db", "approved": true, "feedback": "fine" }, "__principal": "ana" });
            dispatch_rpc(state.clone(), "resolve_human_gate", args.clone()).await.unwrap();
            let gate = store.get_gate("req-db").unwrap().unwrap();
            assert_eq!((gate.status.as_str(), gate.approved, gate.decided_by.as_deref(), gate.channel.as_deref()), ("decided", Some(true), Some("ana"), Some("api")));
            assert!(dispatch_rpc(state.clone(), "resolve_human_gate", args).await.is_err(), "a second answer is refused");
            assert!(dispatch_rpc(state, "list_pending_gates", json!({})).await.unwrap().as_array().unwrap().is_empty());
        })
        .await;
}

/// The signing secret is a process-wide environment variable.
pub(super) static LINK_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) fn reply_text(reply: &Reply) -> String {
    match &reply.body {
        crate::gateway::ReplyBody::Full(bytes) => String::from_utf8_lossy(bytes).to_string(),
        _ => String::new(),
    }
}

pub(super) fn link_request(method: &str, body: &str) -> ParsedRequest {
    ParsedRequest {
        method: method.into(),
        path: "/approve/x".into(),
        headers: HashMap::new(),
        body: body.as_bytes().to_vec(),
        keep_alive: false,
    }
}

pub(super) fn link_token(url: &str) -> String {
    url.rsplit('/').next().unwrap().to_string()
}

pub(super) fn open_link_gate(
    store: &crate::runstore::RunStore,
    id: &str,
    four_eyes: bool,
    form: Option<Value>,
) {
    store.record(&EngineEvent::RunStarted {
        run_id: format!("run-{id}"),
        workflow_name: "wf".into(),
    });
    store
        .open_gate(&crate::runstore::NewGate {
            request_id: id.into(),
            run_id: format!("run-{id}"),
            node_id: "n1".into(),
            node_title: "Review".into(),
            iteration: 1,
            message: "ok?".into(),
            preview: String::new(),
            channels: vec![],
            timeout_ms: None,
            form_schema: form,
            form_initial: None,
            four_eyes,
            deadline_ms: None,
        })
        .unwrap();
}

#[tokio::test]
pub(super) async fn approval_links_decide_once_and_only_after_confirmation() {
    let _env = LINK_ENV.lock().await;
    std::env::set_var(
        "LOORS_APPROVAL_LINK_SECRET",
        "approval-link-test-secret-0123456789abcdef",
    );
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    open_link_gate(&store, "req-link", false, None);
    let state = HeadlessState::new_local();
    let far = u64::MAX / 4;
    let (approve, reject) = crate::engine::approval_links::links_for(
        "https://loors.example.com",
        "req-link",
        "ana@acme.com",
        far,
    )
    .unwrap();
    crate::runstore::with_store(store.clone(), async {
        // Opening the link (what a mail scanner does) changes nothing.
        let (page, who) =
            approval_link_reply(&state, &link_request("GET", ""), &link_token(&approve)).await;
        assert_eq!((page.status, who.as_str()), (200, "link:ana@acme.com"));
        assert!(reply_text(&page).contains("<form"));
        assert_eq!(
            store.get_gate("req-link").unwrap().unwrap().status,
            "pending"
        );
        // Confirming decides, as that person, through the link channel.
        let (done, _) =
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&approve)).await;
        assert_eq!(done.status, 200);
        let gate = store.get_gate("req-link").unwrap().unwrap();
        assert_eq!(
            (
                gate.status.as_str(),
                gate.approved,
                gate.decided_by.as_deref(),
                gate.channel.as_deref()
            ),
            (
                "decided",
                Some(true),
                Some("link:ana@acme.com"),
                Some("link")
            )
        );
        // The same link, and the sibling link, are now spent.
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&approve))
                .await
                .0
                .status,
            200
        );
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&reject))
                .await
                .0
                .status,
            200
        );
        assert!(reply_text(
            &approval_link_reply(&state, &link_request("GET", ""), &link_token(&reject))
                .await
                .0
        )
        .contains("already been decided"));
    })
    .await;
    std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
}

#[tokio::test]
pub(super) async fn a_link_cannot_be_replayed_and_forged_or_expired_links_are_refused() {
    let _env = LINK_ENV.lock().await;
    std::env::set_var(
        "LOORS_APPROVAL_LINK_SECRET",
        "approval-link-test-secret-0123456789abcdef",
    );
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    open_link_gate(&store, "req-a", false, None);
    let state = HeadlessState::new_local();
    let far = u64::MAX / 4;
    let (approve, _) = crate::engine::approval_links::links_for(
        "https://loors.example.com",
        "req-a",
        "ana@acme.com",
        far,
    )
    .unwrap();
    let token = link_token(&approve);
    crate::runstore::with_store(store.clone(), async {
        // Forged, tampered and expired links all look the same from outside.
        let tampered = format!("{}x", token);
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &tampered)
                .await
                .0
                .status,
            404
        );
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), "garbage")
                .await
                .0
                .status,
            404
        );
        let secret = crate::engine::approval_links::secret().unwrap();
        let old = crate::engine::approval_links::issue(&secret, "req-a", "ana@acme.com", true, 1);
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &old)
                .await
                .0
                .status,
            404
        );
        assert_eq!(store.get_gate("req-a").unwrap().unwrap().status, "pending");
        // A link for a gate that does not exist is refused too.
        let other =
            crate::engine::approval_links::issue(&secret, "nope", "ana@acme.com", true, far);
        assert_eq!(
            approval_link_reply(&state, &link_request("GET", ""), &other)
                .await
                .0
                .status,
            404
        );
        // Spent nonce: consume it directly, then the (still pending) gate refuses the replay.
        assert!(store
            .consume_gate_link(
                &crate::engine::approval_links::verify(&secret, &token, 0)
                    .unwrap()
                    .n,
                "req-a"
            )
            .unwrap());
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &token)
                .await
                .0
                .status,
            410
        );
        assert_eq!(store.get_gate("req-a").unwrap().unwrap().status, "pending");
    })
    .await;
    std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
}

#[tokio::test]
pub(super) async fn link_decisions_respect_four_eyes_and_forms() {
    let _env = LINK_ENV.lock().await;
    std::env::set_var(
        "LOORS_APPROVAL_LINK_SECRET",
        "approval-link-test-secret-0123456789abcdef",
    );
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    open_link_gate(&store, "req-4", true, None);
    store.set_run_starter("run-req-4", "ana@acme.com").unwrap();
    open_link_gate(
        &store,
        "req-form",
        false,
        Some(json!({"type": "object", "properties": {"x": {"type": "string"}}})),
    );
    let state = HeadlessState::new_local();
    let far = u64::MAX / 4;
    crate::runstore::with_store(store.clone(), async {
        // The person who started the run cannot approve their own gate from an e-mail link.
        let (own, own_reject) = crate::engine::approval_links::links_for(
            "https://loors.example.com",
            "req-4",
            "ana@acme.com",
            far,
        )
        .unwrap();
        let (denied, _) =
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&own)).await;
        assert_eq!(denied.status, 403);
        assert_eq!(store.get_gate("req-4").unwrap().unwrap().status, "pending");
        // The refusal did not spend the link, and someone else can decide.
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&own_reject))
                .await
                .0
                .status,
            403
        );
        let (other, _) = crate::engine::approval_links::links_for(
            "https://loors.example.com",
            "req-4",
            "bea@acme.com",
            far,
        )
        .unwrap();
        assert_eq!(
            approval_link_reply(&state, &link_request("POST", ""), &link_token(&other))
                .await
                .0
                .status,
            200
        );
        assert_eq!(
            store
                .get_gate("req-4")
                .unwrap()
                .unwrap()
                .decided_by
                .as_deref(),
            Some("link:bea@acme.com")
        );
        // A gate with a form is never approved from a link.
        let (form_approve, form_reject) = crate::engine::approval_links::links_for(
            "https://loors.example.com",
            "req-form",
            "bea@acme.com",
            far,
        )
        .unwrap();
        let (page, _) = approval_link_reply(
            &state,
            &link_request("POST", ""),
            &link_token(&form_approve),
        )
        .await;
        assert!(reply_text(&page).contains("only be approved in the panel"));
        assert_eq!(
            store.get_gate("req-form").unwrap().unwrap().status,
            "pending"
        );
        // Rejecting is fine, with the reason the person typed.
        let (done, _) = approval_link_reply(
            &state,
            &link_request("POST", "feedback=too+risky"),
            &link_token(&form_reject),
        )
        .await;
        assert_eq!(done.status, 200);
        let gate = store.get_gate("req-form").unwrap().unwrap();
        assert_eq!(
            (gate.status.as_str(), gate.approved),
            ("decided", Some(false))
        );
    })
    .await;
    std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
}

#[test]
pub(super) fn pending_gates_are_tracked_until_the_run_finishes() {
    let state = HeadlessState::new_local();
    let waiting = json!({
        "type": "human_gate_waiting", "request_id": "req-1", "run_id": "run-1",
        "node_id": "n1", "node_title": "Review", "iteration": 1,
        "message": "ok?", "git_diff": "diff", "tabId": "tab-1",
    });
    state.emit_event("loors://engine-event", waiting);
    let list = state.list_pending_gates();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["request_id"], json!("req-1"));
    assert_eq!(list[0]["tabId"], json!("tab-1"));
    assert!(list[0].get("type").is_none());

    // Unrelated events and other runs do not clear it.
    state.emit_event(
        "loors://engine-event",
        json!({"type": "run_finished", "run_id": "other"}),
    );
    assert_eq!(state.list_pending_gates().len(), 1);

    state.emit_event(
        "loors://engine-event",
        json!({"type": "run_finished", "run_id": "run-1"}),
    );
    assert!(state.list_pending_gates().is_empty());

    state.emit_event(
        "loors://engine-event",
        json!({
            "type": "human_gate_waiting", "request_id": "req-2", "run_id": "run-2",
        }),
    );
    state.forget_pending_gate("req-2");
    assert!(state.list_pending_gates().is_empty());
}

#[test]
pub(super) fn a_gate_answered_elsewhere_leaves_the_pending_list_at_once() {
    let state = HeadlessState::new_local();
    state.emit_event(
        "loors://engine-event",
        json!({
            "type": "human_gate_waiting", "request_id": "req-9", "run_id": "run-9",
        }),
    );
    assert_eq!(state.list_pending_gates().len(), 1);
    // Answered through Telegram/email: the run keeps going, the gate must not linger.
    state.emit_event(
        "loors://engine-event",
        json!({
            "type": "human_gate_resolved", "request_id": "req-9", "run_id": "run-9",
        }),
    );
    assert!(state.list_pending_gates().is_empty());
}

#[test]
pub(super) fn auth_failure_budget_is_bounded_and_expires() {
    let mut failures = AuthFailures::default();
    let now = std::time::Instant::now();
    let peer = "127.0.0.1".parse().unwrap();
    let other = "127.0.0.2".parse().unwrap();
    for _ in 0..AUTH_FAILURE_LIMIT {
        assert!(failures.record(peer, now));
    }
    assert!(!failures.record(peer, now));
    assert!(failures.record(other, now));
    assert!(failures.record(peer, now + AUTH_WINDOW));
}

#[test]
pub(super) fn rejects_rebinding_and_cross_origin_requests() {
    let mut req = ParsedRequest {
        method: "POST".into(),
        path: "/api/rpc/ping_engine".into(),
        headers: HashMap::new(),
        body: Vec::new(),
        keep_alive: true,
    };
    let local = "127.0.0.1:8080".parse().unwrap();
    req.headers
        .insert("host".into(), "evil.example:8080".into());
    assert!(!request_origin_allowed(&req, local, false));
    req.headers.insert("host".into(), "localhost:8080".into());
    assert!(request_origin_allowed(&req, local, false));
    req.headers
        .insert("origin".into(), "https://evil.example".into());
    assert!(!request_origin_allowed(&req, local, false));
    assert!(!request_origin_allowed(&req, local, true));
    req.headers
        .insert("origin".into(), "http://localhost:8080".into());
    assert!(request_origin_allowed(&req, local, false));
}
