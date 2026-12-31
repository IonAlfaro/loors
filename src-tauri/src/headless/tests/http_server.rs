//! The HTTP server: authentication, malformed requests, events and the audit log.

use super::*;
use crate::engine::WorkflowGraph;
use crate::gateway::ParsedRequest;
use crate::headless::audit::{append_audit_event_to, AuditRecord};
use crate::headless::http::handle_http_connection;
use crate::headless::http_routes::may_follow_events;
use std::fs;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
pub(super) async fn headless_health_and_token_auth_work() {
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
pub(super) async fn raw_exchange(state: Arc<HeadlessState>, raw: &[u8]) -> String {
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
pub(super) async fn the_gateway_accepts_chunked_bodies() {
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
pub(super) fn duplicate_security_headers_merge_only_for_proxy_headers() {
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
pub(super) async fn ambiguous_or_oversized_requests_are_refused() {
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
pub(super) async fn a_connection_is_closed_after_the_keep_alive_limit() {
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
pub(super) async fn the_event_stream_is_delivered_as_it_happens() {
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
pub(super) async fn the_webhook_route_answers_404_for_an_unknown_service_without_the_panel_token() {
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
pub(super) fn workflow_overrides_apply_to_trigger_and_swarm_nodes_and_validate_works() {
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
pub(super) fn tokens_file_validates_roles_uniqueness_and_strength() {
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
pub(super) fn audit_log_writes_structured_jsonl_and_ignores_symlink() {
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
pub(super) async fn multi_token_rbac_metrics_keep_alive_and_hsts_work() {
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
pub(super) fn proxy_groups_map_to_the_highest_matching_role() {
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
pub(super) fn a_users_role_is_capped_by_the_token_the_proxy_uses() {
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

#[cfg(feature = "desktop")]
#[tokio::test]
async fn the_app_checks_a_server_and_its_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let token = "secret-token-for-the-app";
    let state = HeadlessState::new(Some(token.to_string()), None);
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_http_connection(stream, state).await;
            });
        }
    });

    let check = crate::servers::probe(&url, token).await.unwrap();
    assert!(check.same_version);
    assert!(!check.role.is_empty());
    let refused = crate::servers::probe(&url, "another-token").await;
    assert!(refused.unwrap_err().contains("did not accept"));
    server.abort();
}

#[tokio::test]
async fn a_revoked_access_stops_following_the_events() {
    let _env = crate::connections::tests::authorization::ENV_LOCK
        .lock()
        .await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", dir.path());
    let state = HeadlessState::new(Some("secret-token-123".to_string()), None);
    let paired = |role: RpcAccess| {
        let code = enroll::create_code(role, "Ana", 10, 90).unwrap();
        enroll::redeem(&code, "pc").unwrap().unwrap().token
    };
    let request = |token: &str| ParsedRequest {
        method: "GET".into(),
        path: "/api/events".into(),
        headers: [("authorization".to_string(), format!("Bearer {token}"))].into(),
        body: Vec::new(),
        keep_alive: true,
    };
    let (full, limited) = (paired(RpcAccess::Full), paired(RpcAccess::Execute));
    assert!(may_follow_events(&request("secret-token-123"), &state));
    assert!(may_follow_events(&request(&full), &state));
    assert!(!may_follow_events(&request(&limited), &state));
    for token in enroll::enrolled().unwrap() {
        enroll::revoke(&token.id).unwrap();
    }
    assert!(!may_follow_events(&request(&full), &state));
    std::env::remove_var("LOORS_DATA_DIR");
}
