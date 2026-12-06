
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn rpc_policy_rejects_unlisted_and_mutating_methods() {
    assert!(RpcAccess::ReadOnly.allows("ping_engine"));
    assert!(!RpcAccess::ReadOnly.allows("start_workflow"));
    assert!(!RpcAccess::Execute.allows("start_workflow"));
    assert!(!RpcAccess::Execute.allows("run_agent_turn"));
    assert!(!RpcAccess::Execute.allows("send_agent_instruction"));
    assert!(!RpcAccess::Execute.allows("resolve_agent_permission"));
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
    assert!(RpcAccess::Full.allows("install_runtime"));
    assert!(!RpcAccess::Execute.allows("resume_run"));
}

#[test]
fn approver_role_can_only_review_and_decide_gates() {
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
fn artifact_urls_are_split_decoded_and_limited_to_readers_of_the_history() {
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
fn operator_role_launches_only_published_workflows_and_decides_gates() {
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
async fn a_stored_gate_can_be_listed_and_answered_without_its_run_being_live() {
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
static LINK_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn reply_text(reply: &Reply) -> String {
    match &reply.body {
        crate::gateway::ReplyBody::Full(bytes) => String::from_utf8_lossy(bytes).to_string(),
        _ => String::new(),
    }
}

fn link_request(method: &str, body: &str) -> ParsedRequest {
    ParsedRequest {
        method: method.into(),
        path: "/approve/x".into(),
        headers: HashMap::new(),
        body: body.as_bytes().to_vec(),
        keep_alive: false,
    }
}

fn link_token(url: &str) -> String {
    url.rsplit('/').next().unwrap().to_string()
}

fn open_link_gate(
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
async fn approval_links_decide_once_and_only_after_confirmation() {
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
async fn a_link_cannot_be_replayed_and_forged_or_expired_links_are_refused() {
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
async fn link_decisions_respect_four_eyes_and_forms() {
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
fn pending_gates_are_tracked_until_the_run_finishes() {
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
fn a_gate_answered_elsewhere_leaves_the_pending_list_at_once() {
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
fn auth_failure_budget_is_bounded_and_expires() {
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
fn rejects_rebinding_and_cross_origin_requests() {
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

#[tokio::test]
async fn headless_health_and_token_auth_work() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = HeadlessState::new(Some("secret-token-123".to_string()), None);

    let srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((s, _)) = listener.accept().await {
                let st = state.clone();
                tokio::spawn(async move {
                    let _ = handle_http_connection(s, st).await;
                });
            }
        }
    });

    let client = reqwest::Client::new();
    // 1. Public healthcheck works without token
    let health: Value = client
        .get(format!("http://127.0.0.1:{port}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["authRequired"], json!(true));

    // 2. Protected RPC rejects missing token
    let unauth = client
        .post(format!("http://127.0.0.1:{port}/api/rpc/ping_engine"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    // 3. Protected RPC succeeds with Bearer token
    let authed: Value = client
        .post(format!("http://127.0.0.1:{port}/api/rpc/ping_engine"))
        .bearer_auth("secret-token-123")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(authed["ok"], json!(true));
    assert_eq!(authed["data"], json!("loors-core ready (headless)"));

    srv.abort();
}

/// Sends raw bytes to a gateway-served connection and returns everything it answers.
async fn raw_exchange(state: Arc<HeadlessState>, raw: &[u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((s, _)) = listener.accept().await {
            let _ = handle_http_connection(s, state).await;
        }
    });
    let mut client = TcpStream::connect(addr).await.unwrap();
    let raw = String::from_utf8_lossy(raw).replace("{HOST}", &addr.to_string());
    client.write_all(raw.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn the_gateway_accepts_chunked_bodies() {
    let state = HeadlessState::new(None, None);
    let raw = "POST /api/rpc/ping_engine HTTP/1.1@Host: {HOST}@Transfer-Encoding: chunked@Connection: close@@2@{}@0@@";
    let answer = raw_exchange(state, raw.replace('@', "\r\n").as_bytes()).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("loors-core ready"), "{answer}");
    assert!(
        answer
            .to_ascii_lowercase()
            .contains("x-content-type-options: nosniff"),
        "{answer}"
    );
}

#[test]
fn duplicate_security_headers_merge_only_for_proxy_headers() {
    let request = |headers: &[(&str, &str)]| {
        let mut builder = hyper::Request::builder().uri("/api/health");
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        builder.body(()).unwrap().into_parts().0
    };
    let (_, _, merged) = crate::gateway::parse_head(&request(&[
        ("x-forwarded-for", "10.0.0.1"),
        ("x-forwarded-for", "10.0.0.2"),
    ]))
    .unwrap();
    assert_eq!(
        merged.get("x-forwarded-for").map(String::as_str),
        Some("10.0.0.1, 10.0.0.2")
    );
    assert!(crate::gateway::parse_head(&request(&[
        ("authorization", "Bearer a"),
        ("authorization", "Bearer b")
    ]))
    .is_err());
    assert!(crate::gateway::parse_head(&request(&[("host", "a"), ("host", "b")])).is_err());
    let absolute = hyper::Request::builder()
        .uri("http://evil.example/api/health")
        .body(())
        .unwrap()
        .into_parts()
        .0;
    assert!(crate::gateway::parse_head(&absolute).is_err());
    let repeated = hyper::Request::builder()
        .uri("/x?a=1&a=2")
        .body(())
        .unwrap()
        .into_parts()
        .0;
    assert!(crate::gateway::parse_head(&repeated).is_err());
}

#[tokio::test]
async fn ambiguous_or_oversized_requests_are_refused() {
    let state = HeadlessState::new(None, None);
    let smuggled = "POST /api/rpc/ping_engine HTTP/1.1@Host: {HOST}@Content-Length: 2@Transfer-Encoding: chunked@@0@@";
    let answer = raw_exchange(state.clone(), smuggled.replace('@', "\r\n").as_bytes()).await;
    // hyper lets Transfer-Encoding win over Content-Length (RFC 9112) and closes the connection.
    let lowered = answer.to_ascii_lowercase();
    assert!(
        lowered
            .lines()
            .any(|l| l.starts_with("connection:") && l.contains("close")),
        "{answer}"
    );
    let huge = format!(
        "POST /api/rpc/ping_engine HTTP/1.1@Host: {{HOST}}@Content-Length: {}@Connection: close@@",
        crate::gateway::MAX_BODY_BYTES + 1
    );
    let answer = raw_exchange(state, huge.replace('@', "\r\n").as_bytes()).await;
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
}

#[tokio::test]
async fn a_connection_is_closed_after_the_keep_alive_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = HeadlessState::new(None, None);
    tokio::spawn(async move {
        if let Ok((s, _)) = listener.accept().await {
            let _ = handle_http_connection(s, state).await;
        }
    });
    let mut client = TcpStream::connect(addr).await.unwrap();
    let one = format!("GET /api/health HTTP/1.1@Host: {addr}@@").replace('@', "\r\n");
    for _ in 0..crate::gateway::MAX_KEEP_ALIVE_REQUESTS {
        client.write_all(one.as_bytes()).await.unwrap();
    }
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out);
    assert_eq!(
        text.matches("HTTP/1.1 200").count(),
        crate::gateway::MAX_KEEP_ALIVE_REQUESTS,
        "{text}"
    );
    assert!(text.to_ascii_lowercase().contains("connection: close"));
}

#[tokio::test]
async fn the_event_stream_is_delivered_as_it_happens() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = HeadlessState::new(None, None);
    let emitter = state.clone();
    tokio::spawn(async move {
        if let Ok((s, _)) = listener.accept().await {
            let _ = handle_http_connection(s, state).await;
        }
    });
    let mut client = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET /api/events HTTP/1.1@Host: {addr}@@").replace('@', "\r\n");
    client.write_all(request.as_bytes()).await.unwrap();
    let mut seen = String::new();
    let mut buf = [0u8; 2048];
    let mut sent = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !seen.contains("ping-from-test") && tokio::time::Instant::now() < deadline {
        let n = tokio::time::timeout(Duration::from_millis(500), client.read(&mut buf)).await;
        if let Ok(Ok(n)) = n {
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        if !sent && seen.contains(": connected") {
            emitter.emit_event("loors://test", json!("ping-from-test"));
            sent = true;
        }
    }
    assert!(
        seen.to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "{seen}"
    );
    assert!(seen.contains("data: {"), "{seen}");
    assert!(seen.contains("ping-from-test"), "{seen}");
}

#[tokio::test]
async fn the_webhook_route_answers_404_for_an_unknown_service_without_the_panel_token() {
    let state = HeadlessState::new(
        Some("secret-token-123456789012345678901234".to_string()),
        None,
    );
    let raw =
        "POST /webhooks/missing HTTP/1.1@Host: {HOST}@Content-Length: 2@Connection: close@@{}";
    let answer = raw_exchange(state, raw.replace('@', "\r\n").as_bytes()).await;
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    assert!(answer.contains("No webhook service"), "{answer}");
}

#[test]
fn workflow_overrides_apply_to_trigger_and_swarm_nodes_and_validate_works() {
    use crate::engine::types::{GraphEdge, GraphNode, GraphNodeData};
    let mut graph = WorkflowGraph {
        name: "hourly-audit".into(),
        nodes: vec![
            GraphNode {
                id: "t1".into(),
                data: GraphNodeData {
                    kind: "trigger".into(),
                    title: "Cron".into(),
                    config: HashMap::from([
                        ("triggerType".into(), json!("cron")),
                        ("cronExpr".into(), json!("0 * * * *")),
                    ]),
                },
            },
            GraphNode {
                id: "sw".into(),
                data: GraphNodeData {
                    kind: "swarm".into(),
                    title: "Swarm".into(),
                    config: HashMap::from([(
                        "workers".into(),
                        json!([{"name":"w1","modelPath":"old.gguf"}]),
                    )]),
                },
            },
        ],
        edges: vec![GraphEdge {
            id: "e1".into(),
            source: "t1".into(),
            source_handle: Some("exec".into()),
            target: "sw".into(),
            target_handle: Some("exec".into()),
        }],
    };

    assert!(graph_uses_local_model(&graph));
    apply_workflow_overrides(
        &mut graph,
        Some("/srv/repo"),
        Some("Check status"),
        Some("cloud::openai::gpt-4o-mini"),
        Some(120),
        Some(15),
    );
    assert!(!graph_uses_local_model(&graph));
    assert_eq!(graph.nodes[0].data.config["workspace"], json!("/srv/repo"));
    assert_eq!(
        graph.nodes[0].data.config["payloadTemplate"],
        json!("Check status")
    );
    assert_eq!(graph.nodes[0].data.config["maxRunSeconds"], json!(120));
    assert_eq!(graph.nodes[0].data.config["maxLlmCalls"], json!(15));

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hourly-audit.loors.json");
    fs::write(&file, serde_json::to_string(&graph).unwrap()).unwrap();
    let report = validate_workflow_headless(file.to_str().unwrap(), true).unwrap();
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["trigger"]["type"], json!("cron"));
    assert_eq!(report["usesLocalModel"], json!(false));
}

#[test]
fn tokens_file_validates_roles_uniqueness_and_strength() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tokens.json");
    let ro_tok = "r".repeat(36);
    let ops_tok = "o".repeat(36);
    let admin_tok = "a".repeat(36);
    fs::write(
        &file,
        serde_json::to_string(&json!({
            "tokens": [
                {"id": "viewer", "token": ro_tok},
                {"id": "ops-bot", "token": ops_tok, "role": "execute"},
                {"id": "admin", "token": admin_tok, "role": "full"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let entries = load_tokens_file(&file).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].role, RpcAccess::ReadOnly); // fail-closed default
    assert_eq!(entries[1].role, RpcAccess::Execute);
    assert_eq!(entries[2].role, RpcAccess::Full);

    // Duplicate id fails
    fs::write(
        &file,
        serde_json::to_string(&json!([
            {"id": "dup", "token": ro_tok, "role": "readonly"},
            {"id": "dup", "token": ops_tok, "role": "execute"}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(load_tokens_file(&file).is_err());

    // Distinct identities cannot share a credential.
    fs::write(
        &file,
        json!([
            {"id": "viewer", "token": ro_tok, "role": "readonly"},
            {"id": "admin", "token": ro_tok, "role": "full"}
        ])
        .to_string(),
    )
    .unwrap();
    assert!(load_tokens_file(&file).is_err());

    // Short token fails
    fs::write(
        &file,
        serde_json::to_string(&json!([{"id": "weak", "token": "too-short", "role": "full"}]))
            .unwrap(),
    )
    .unwrap();
    assert!(load_tokens_file(&file).is_err());
}

#[test]
fn audit_log_writes_structured_jsonl_and_ignores_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("audit.jsonl");
    append_audit_event_to(
        &log_path,
        &AuditRecord {
            principal: "ops-bot",
            role: "execute",
            peer: "127.0.0.1",
            method: "POST",
            path: "/api/rpc/stop_workflow",
            cmd: Some("stop_workflow"),
            status: 200,
            duration_ms: 3,
            ok: true,
        },
    );
    let raw = fs::read_to_string(&log_path).unwrap();
    let parsed: Value = serde_json::from_str(raw.trim()).unwrap();
    assert_eq!(parsed["principal"], json!("ops-bot"));
    assert_eq!(parsed["role"], json!("execute"));
    assert_eq!(parsed["cmd"], json!("stop_workflow"));
    assert_eq!(parsed["status"], json!(200));
    assert_eq!(parsed["ok"], json!(true));
}

#[tokio::test]
async fn multi_token_rbac_metrics_keep_alive_and_hsts_work() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ro_tok = "a".repeat(36);
    let ops_tok = "b".repeat(36);
    let state = HeadlessState::new_with_tokens(
        vec![
            TokenEntry {
                id: "viewer".into(),
                secret: ro_tok.clone(),
                role: RpcAccess::ReadOnly,
            },
            TokenEntry {
                id: "ops".into(),
                secret: ops_tok.clone(),
                role: RpcAccess::Execute,
            },
        ],
        None,
        RpcAccess::Full,
    );

    let srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((s, _)) = listener.accept().await {
                let st = state.clone();
                tokio::spawn(async move {
                    let _ = handle_http_connection(s, st).await;
                });
            }
        }
    });

    let client = reqwest::Client::new();
    // 1. Viewer can read /metrics and ping_engine, gets 403 on stop_workflow & /api/events
    let metrics_res = client
        .get(format!("http://{addr}/metrics"))
        .bearer_auth(&ro_tok)
        .header("X-Forwarded-Proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(metrics_res.status().as_u16(), 200);
    assert!(metrics_res
        .headers()
        .get("strict-transport-security")
        .is_some());
    let metrics_text = metrics_res.text().await.unwrap();
    assert!(metrics_text.contains("loors_http_requests_total"));
    assert!(metrics_text.contains("loors_llm_calls_total"));

    let ro_stop = client
        .post(format!("http://{addr}/api/rpc/stop_workflow"))
        .bearer_auth(&ro_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(ro_stop.status().as_u16(), 403);

    // 2. Ops token can call stop_workflow (200) and verify principal/role, but gets 403 on start_workflow
    let ops_verify: Value = client
        .post(format!("http://{addr}/api/auth/verify"))
        .bearer_auth(&ops_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ops_verify["principal"], json!("ops"));
    assert_eq!(ops_verify["role"], json!("execute"));

    let ops_stop = client
        .post(format!("http://{addr}/api/rpc/stop_workflow"))
        .bearer_auth(&ops_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(ops_stop.status().as_u16(), 200);

    let ops_start = client
        .post(format!("http://{addr}/api/rpc/start_workflow"))
        .bearer_auth(&ops_tok)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(ops_start.status().as_u16(), 403);

    // 3. Explicit single-TCP-connection HTTP/1.1 keep-alive test (2 sequential requests over 1 socket)
    async fn read_one_http_response(stream: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected EOF before HTTP headers");
            raw.extend_from_slice(&tmp[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = std::str::from_utf8(&raw[..header_end]).unwrap();
        let content_len: usize = head
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_len {
            let n = stream.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected EOF before HTTP body");
            raw.extend_from_slice(&tmp[..n]);
        }
        String::from_utf8_lossy(&raw[..header_end + content_len]).to_string()
    }

    let mut raw_stream = TcpStream::connect(addr).await.unwrap();
    let req1 =
        format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: keep-alive\r\n\r\n");
    raw_stream.write_all(req1.as_bytes()).await.unwrap();
    let resp1 = read_one_http_response(&mut raw_stream).await;
    assert!(resp1.contains("HTTP/1.1 200 OK"));
    assert!(resp1
        .to_ascii_lowercase()
        .contains("connection: keep-alive"));

    let req2 = format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    raw_stream.write_all(req2.as_bytes()).await.unwrap();
    let resp2 = read_one_http_response(&mut raw_stream).await;
    assert!(resp2.contains("HTTP/1.1 200 OK"));
    assert!(resp2.to_ascii_lowercase().contains("connection: close"));

    srv.abort();
}

#[test]
fn proxy_groups_map_to_the_highest_matching_role() {
    let map = GroupRoleMap::parse(
        "X-Forwarded-Groups",
        "loors-ops=execute, loors-admins=full,loors-approvers=approver",
    )
    .unwrap()
    .unwrap();
    assert_eq!(map.role_for(Some("staff, LOORS-OPS")), RpcAccess::Execute);
    assert_eq!(
        map.role_for(Some("loors-approvers;loors-admins")),
        RpcAccess::Full
    );
    assert_eq!(map.role_for(Some("staff,visitors")), RpcAccess::ReadOnly);
    assert_eq!(map.role_for(None), RpcAccess::ReadOnly);
    assert!(GroupRoleMap::parse("", "a=full").unwrap().is_none());
    assert!(GroupRoleMap::parse("X-Groups", "").is_err());
    assert!(GroupRoleMap::parse("X-Groups", "ops").is_err());
    assert!(GroupRoleMap::parse("X-Groups", "ops=superuser").is_err());
}

#[test]
fn a_users_role_is_capped_by_the_token_the_proxy_uses() {
    let map = GroupRoleMap::parse("x-forwarded-groups", "loors-admins=full,loors-ops=execute")
        .unwrap()
        .unwrap();
    // A token limited to `execute` cannot be raised by an admin group...
    assert_eq!(
        RpcAccess::Execute.cap(map.role_for(Some("loors-admins"))),
        RpcAccess::Execute
    );
    // ...and a full-access proxy token is lowered to what the user's groups allow.
    assert_eq!(
        RpcAccess::Full.cap(map.role_for(Some("loors-ops"))),
        RpcAccess::Execute
    );
    assert_eq!(RpcAccess::Full.cap(map.role_for(None)), RpcAccess::ReadOnly);
}
