
use super::*;
use crate::engine::types::{GraphEdge, GraphNode, GraphNodeData};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn graph_with_trigger(config: HashMap<String, Value>) -> WorkflowGraph {
    WorkflowGraph {
        name: "test-svc".into(),
        nodes: vec![
            GraphNode {
                id: "t1".into(),
                data: GraphNodeData {
                    kind: "trigger".into(),
                    title: "Trigger".into(),
                    config,
                },
            },
            GraphNode {
                id: "out".into(),
                data: GraphNodeData {
                    kind: "output".into(),
                    title: "Done".into(),
                    config: HashMap::from([("label".into(), json!("ok"))]),
                },
            },
        ],
        edges: vec![GraphEdge {
            id: "e1".into(),
            source: "t1".into(),
            source_handle: Some("exec".into()),
            target: "out".into(),
            target_handle: Some("exec".into()),
        }],
    }
}

#[test]
fn parses_cron_email_and_telegram_trigger_configs() {
    let cron_graph = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("cron")),
        ("cronExpr".into(), json!("0 */2 * * *")),
    ]));
    let parsed = parse_trigger_config(&cron_graph).unwrap();
    assert_eq!(parsed.spec.kind_name(), "cron");
    assert_eq!(parsed.concurrency, ConcurrencyPolicy::Skip);

    let email_graph = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("email")),
        ("emailMode".into(), json!("webhook")),
        ("emailWebhookPort".into(), json!(14299)),
        ("emailAuthToken".into(), json!("a".repeat(32))),
        (
            "emailAllowedSenders".into(),
            json!("@corp.example, boss@partner.org"),
        ),
    ]));
    let parsed_email = parse_trigger_config(&email_graph).unwrap();
    assert_eq!(parsed_email.spec.kind_name(), "email");
    assert_eq!(parsed_email.concurrency, ConcurrencyPolicy::Queue);

    let imap_graph = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("email")),
        ("emailMode".into(), json!("imap")),
        ("imapHost".into(), json!("imap.empresa.com")),
        ("imapPort".into(), json!(993)),
        ("imapUser".into(), json!("quejas@empresa.com")),
        ("imapPassword".into(), json!("secret")),
    ]));
    let parsed_imap = parse_trigger_config(&imap_graph).unwrap();
    assert_eq!(parsed_imap.spec.kind_name(), "email");
    assert!(parsed_imap.spec.describe().contains("imap.empresa.com:993"));

    let bad_tg = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("telegram")),
        ("botToken".into(), json!("123:abc")),
    ]));
    assert!(parse_trigger_config(&bad_tg).is_err());
}

#[test]
fn email_sender_allowlist_and_json_parser_handle_standard_and_graph_payloads() {
    let allowed = vec!["@empresa.com".to_string(), "ceo@partner.org".to_string()];
    assert!(sender_allowed("Ana <ana@empresa.com>", &allowed));
    assert!(sender_allowed("ceo@partner.org", &allowed));
    assert!(!sender_allowed("attacker@evil.com", &allowed));

    let ms_graph = json!({
        "id": "msg-42",
        "subject": "Invoice #12",
        "from": { "emailAddress": { "address": "billing@empresa.com" } },
        "body": { "content": "Please process invoice #12" }
    });
    let email = parse_email_json(&ms_graph).unwrap();
    assert_eq!(email.message_id, "msg-42");
    assert_eq!(email.from, "billing@empresa.com");
    assert_eq!(email.subject, "Invoice #12");
    assert_eq!(email.body, "Please process invoice #12");
}

#[tokio::test]
async fn multiple_independent_services_run_concurrently_without_cancelling_each_other() {
    let manager = TriggerManager::default();
    let engine = EngineManager::default();
    let finished = Arc::new(Mutex::new(Vec::<String>::new()));
    let finished_cb = finished.clone();
    let sink: TriggerEventSink = Arc::new(move |tab_id, ev| {
        if matches!(
            ev,
            EngineEvent::RunFinished {
                outcome: RunOutcomeKind::Completed,
                ..
            }
        ) {
            if let Ok(mut g) = finished_cb.lock() {
                g.push(tab_id);
            }
        }
    });

    let g1 = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("interval")),
        ("intervalMinutes".into(), json!(60)),
    ]));
    let g2 = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("cron")),
        ("cronExpr".into(), json!("@hourly")),
    ]));

    manager
        .start_workflow_service(
            "svc-one".into(),
            g1,
            RuntimeBackendKind::Cpu,
            engine.clone(),
            sink.clone(),
            ServiceOverrides {
                run_immediately: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    manager
        .start_workflow_service(
            "svc-two".into(),
            g2,
            RuntimeBackendKind::Cpu,
            engine.clone(),
            sink,
            ServiceOverrides {
                run_immediately: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let status = manager.status();
    assert_eq!(status.services.len(), 2);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while finished.lock().unwrap().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let done = finished.lock().unwrap().clone();
    assert!(done.iter().any(|t| t.starts_with("svc:svc-one:")));
    assert!(done.iter().any(|t| t.starts_with("svc:svc-two:")));

    manager.stop_all();
    assert!(manager.status().services.is_empty());
}

fn failing_graph(max_attempts: Option<u64>) -> WorkflowGraph {
    let mut config = HashMap::from([
        ("triggerType".into(), json!("interval")),
        ("intervalMinutes".into(), json!(60)),
    ]);
    if let Some(n) = max_attempts {
        config.insert("maxAttempts".into(), json!(n));
    }
    let mut graph = graph_with_trigger(config);
    // An HTTP node without a URL fails the run.
    graph.nodes[1].data.kind = "http_request".into();
    graph.nodes[1].data.config =
        HashMap::from([("url".into(), json!("")), ("method".into(), json!("GET"))]);
    graph
}

async fn wait_for_event(
    store: &crate::runstore::RunStore,
    service: &str,
    status: &str,
) -> crate::runstore::TriggerEventRow {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        store.flush();
        let rows = store
            .list_trigger_events(Some(service), Some(status), 10, 0)
            .unwrap();
        if let Some(row) = rows.into_iter().next() {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no {status} event for {service}: {:?}",
            store.list_trigger_events(None, None, 10, 0)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn quiet_sink() -> TriggerEventSink {
    Arc::new(|_tab, _ev| {})
}

#[tokio::test]
async fn every_event_is_stored_and_a_finished_run_closes_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        let graph = graph_with_trigger(HashMap::from([
            ("triggerType".into(), json!("interval")),
            ("intervalMinutes".into(), json!(60)),
        ]));
        manager
            .start_workflow_service(
                "svc-ok".into(),
                graph,
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides {
                    run_immediately: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let done = wait_for_event(&store, "svc-ok", "done").await;
        assert_eq!((done.source.as_str(), done.attempts), ("interval", 1));
        assert!(done.run_id.is_some());
        manager.stop_all();
    })
    .await;
}

#[tokio::test]
async fn a_failed_event_waits_in_the_dead_letter_queue_until_it_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        manager
            .start_workflow_service(
                "svc-bad".into(),
                failing_graph(None),
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides {
                    run_immediately: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let dead = wait_for_event(&store, "svc-bad", "dead").await;
        assert_eq!(
            dead.attempts, 1,
            "a run is not repeated unless maxAttempts allows it"
        );
        let first_run = dead.run_id.clone().unwrap();

        // A person sends it back: the dispatcher runs it again and it ends up dead again.
        assert!(store.retry_trigger_event(&dead.id).unwrap());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            store.flush();
            let row = store.get_trigger_event(&dead.id).unwrap().unwrap();
            if row.status == "dead" && row.run_id.as_deref() != Some(first_run.as_str()) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the retried event did not run again: {row:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        manager.stop_all();
    })
    .await;
}

#[tokio::test]
async fn the_trigger_node_sets_how_many_attempts_an_event_gets() {
    assert_eq!(trigger_max_attempts(&failing_graph(None)), 1);
    assert_eq!(trigger_max_attempts(&failing_graph(Some(4))), 4);
    assert_eq!(trigger_max_attempts(&failing_graph(Some(99))), 10);
}

async fn post_webhook(port: u16, token: &str, key: Option<&str>, body: &str) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let key_header = key
        .map(|k| format!("Idempotency-Key: {k}\r\n"))
        .unwrap_or_default();
    let request = format!(
            "POST /trigger HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n{key_header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    response
}

fn hmac_hex(secret: &str, signed: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signed);
    hex::encode(mac.finalize().into_bytes())
}

fn with_headers(body: &[u8], headers: &[(&str, String)]) -> TriggerHttpRequest {
    let mut req = signed("unused-secret-value", None, body);
    req.signature = None;
    req.headers = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    req
}

#[test]
fn provider_signature_schemes_verify_what_each_sender_actually_sends() {
    let secret = "provider-shared-secret";
    let body = br#"{"event":"push"}"#;
    let now = now_epoch_secs();

    let github = with_headers(
        body,
        &[(
            "x-hub-signature-256",
            format!("sha256={}", hmac_hex(secret, body)),
        )],
    );
    assert!(SignatureScheme::Github.verify(secret, &github));
    assert!(!SignatureScheme::Github.verify("other-secret-value!!", &github));
    assert!(!SignatureScheme::Github.verify(
        secret,
        &with_headers(
            b"tampered",
            &[(
                "x-hub-signature-256",
                format!("sha256={}", hmac_hex(secret, body))
            )]
        )
    ));

    let stripe_header = |ts: u64| {
        format!(
            "t={ts},v1=deadbeef,v1={}",
            hmac_hex(
                secret,
                format!("{ts}.")
                    .as_bytes()
                    .iter()
                    .chain(body)
                    .copied()
                    .collect::<Vec<u8>>()
                    .as_slice()
            )
        )
    };
    assert!(SignatureScheme::Stripe.verify(
        secret,
        &with_headers(body, &[("stripe-signature", stripe_header(now))])
    ));
    assert!(
        !SignatureScheme::Stripe.verify(
            secret,
            &with_headers(body, &[("stripe-signature", stripe_header(now - 3_600))])
        ),
        "old captures are refused"
    );
    assert!(!SignatureScheme::Stripe.verify(secret, &with_headers(body, &[])));

    let slack_sig = |ts: u64| {
        format!(
            "v0={}",
            hmac_hex(
                secret,
                format!("v0:{ts}:")
                    .as_bytes()
                    .iter()
                    .chain(body)
                    .copied()
                    .collect::<Vec<u8>>()
                    .as_slice()
            )
        )
    };
    let slack = with_headers(
        body,
        &[
            ("x-slack-signature", slack_sig(now)),
            ("x-slack-request-timestamp", now.to_string()),
        ],
    );
    assert!(SignatureScheme::Slack.verify(secret, &slack));
    let slack_old = with_headers(
        body,
        &[
            ("x-slack-signature", slack_sig(now - 3_600)),
            ("x-slack-request-timestamp", (now - 3_600).to_string()),
        ],
    );
    assert!(!SignatureScheme::Slack.verify(secret, &slack_old));

    let generic = SignatureScheme::from_config("generic", "X-Signature", "hmac=").unwrap();
    assert!(generic.verify(
        secret,
        &with_headers(
            body,
            &[("x-signature", format!("hmac={}", hmac_hex(secret, body)))]
        )
    ));
    assert!(
        !generic.verify(
            secret,
            &with_headers(body, &[("x-signature", hmac_hex(secret, body))])
        ),
        "the prefix is required"
    );
}

#[test]
fn signature_modes_are_validated_when_the_trigger_is_read() {
    assert_eq!(
        SignatureScheme::from_config("", "", "").unwrap(),
        SignatureScheme::Loors
    );
    assert_eq!(
        SignatureScheme::from_config("GitHub", "", "").unwrap(),
        SignatureScheme::Github
    );
    assert!(SignatureScheme::from_config("generic", "", "").is_err());
    assert!(SignatureScheme::from_config("md5", "", "").is_err());
}

#[tokio::test]
async fn a_webhook_without_a_port_is_served_only_by_the_router() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    let secret = "github-shared-secret-1234";
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        let graph = graph_with_trigger(HashMap::from([
            ("triggerType".into(), json!("webhook")),
            ("webhookPort".into(), json!(0)),
            ("webhookSigningSecret".into(), json!(secret)),
            ("webhookSignatureMode".into(), json!("github")),
        ]));
        let status = manager
            .start_workflow_service(
                "svc-gh".into(),
                graph,
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides::default(),
            )
            .await
            .unwrap();
        assert!(status.detail.contains("/webhooks/"), "{}", status.detail);
        let body = b"{}".to_vec();
        let request = |sig: String| crate::gateway::ParsedRequest {
            method: "POST".into(),
            path: "/webhooks/svc-gh".into(),
            headers: HashMap::from([("x-hub-signature-256".to_string(), sig)]),
            body: body.clone(),
            keep_alive: false,
        };
        let refused = manager
            .handle_http("svc-gh", &request("sha256=00".into()))
            .await
            .unwrap();
        assert_eq!(refused.status, 401);
        let accepted = manager
            .handle_http(
                "svc-gh",
                &request(format!("sha256={}", hmac_hex(secret, b"{}"))),
            )
            .await
            .unwrap();
        assert!(
            accepted.status == 200 || accepted.status == 202,
            "{}",
            accepted.status
        );
        wait_for_event(&store, "svc-gh", "done").await;
        manager.stop_service("svc-gh");
        store.flush();
    })
    .await;
}

fn slack_event(event_id: &str, channel: &str, user: &str, text: &str) -> Value {
    json!({
        "envelope_id": format!("env-{event_id}"),
        "type": "events_api",
        "payload": {"event_id": event_id, "event": {"type": "app_mention", "user": user, "channel": channel, "text": text, "ts": "1700000000.000100"}}
    })
}

#[test]
fn slack_envelopes_are_read_and_filtered() {
    let mention =
        parse_slack_envelope(&slack_event("Ev1", "C1", "U1", "<@UBOT> resume esto")).unwrap();
    assert_eq!(mention.text, "resume esto");
    assert_eq!(mention.event_id, "Ev1");
    assert_eq!(mention.thread_ts.as_deref(), Some("1700000000.000100"));

    let dm = json!({"envelope_id": "e", "type": "events_api", "payload": {"event_id": "Ev2", "event": {"type": "message", "channel_type": "im", "user": "U1", "channel": "D1", "text": "hola", "ts": "1.2"}}});
    assert_eq!(parse_slack_envelope(&dm).unwrap().channel, "D1");
    let channel_chatter = json!({"envelope_id": "e", "type": "events_api", "payload": {"event": {"type": "message", "channel_type": "channel", "text": "hi", "channel": "C1"}}});
    assert!(
        parse_slack_envelope(&channel_chatter).is_none(),
        "plain channel messages are not for the app"
    );
    let from_bot = json!({"envelope_id": "e", "type": "events_api", "payload": {"event": {"type": "app_mention", "bot_id": "B1", "text": "x", "channel": "C1"}}});
    assert!(parse_slack_envelope(&from_bot).is_none());
    let edited = json!({"envelope_id": "e", "type": "events_api", "payload": {"event": {"type": "message", "subtype": "message_changed", "channel_type": "im"}}});
    assert!(parse_slack_envelope(&edited).is_none());

    let slash = json!({"envelope_id": "env-9", "type": "slash_commands", "payload": {"command": "/loors", "text": "estado", "channel_id": "C1", "user_id": "U1"}});
    let parsed = parse_slack_envelope(&slash).unwrap();
    assert_eq!(
        (parsed.text.as_str(), parsed.event_id.as_str()),
        ("/loors estado", "env-9")
    );
    assert!(parse_slack_envelope(&json!({"type": "interactive", "payload": {}})).is_none());
}

#[test]
fn slack_senders_must_match_every_configured_list() {
    let msg = |channel: &str, user: &str| SlackMessage {
        event_id: "e".into(),
        channel: channel.into(),
        user: user.into(),
        text: "t".into(),
        thread_ts: None,
    };
    let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(
        !slack_sender_allowed(&msg("C1", "U1"), &[], &[]),
        "no lists means nobody"
    );
    assert!(slack_sender_allowed(&msg("C1", "U9"), &list(&["C1"]), &[]));
    assert!(!slack_sender_allowed(&msg("C2", "U1"), &list(&["C1"]), &[]));
    assert!(slack_sender_allowed(&msg("C7", "U1"), &[], &list(&["U1"])));
    assert!(!slack_sender_allowed(
        &msg("C1", "U9"),
        &list(&["C1"]),
        &list(&["U1"])
    ));
    assert_eq!(strip_slack_mentions("<@U1> <@U2> hola <@U3>"), "hola");
}

#[test]
fn a_slack_trigger_needs_an_app_token_and_an_allow_list() {
    let parse = |cfg: Vec<(&str, Value)>| {
        let graph = graph_with_trigger(HashMap::from_iter(
            cfg.into_iter().map(|(k, v)| (k.to_string(), v)),
        ));
        parse_trigger_config(&graph).map(|parsed| parsed.spec)
    };
    assert!(parse(vec![("triggerType", json!("slack"))]).is_err());
    assert!(parse(vec![
        ("triggerType", json!("slack")),
        ("slackAppToken", json!("xoxb-wrong"))
    ])
    .is_err());
    assert!(
        parse(vec![
            ("triggerType", json!("slack")),
            ("slackAppToken", json!("xapp-1-abc"))
        ])
        .is_err(),
        "fail closed without a list"
    );
    let ok = parse(vec![
        ("triggerType", json!("slack")),
        ("slackAppToken", json!("xapp-1-abc")),
        ("slackAllowedChannels", json!("C1, C2")),
    ])
    .unwrap();
    assert_eq!(ok.kind_name(), "slack");
}

#[tokio::test]
async fn a_slack_message_over_socket_mode_starts_one_run_and_is_acknowledged() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = ws_listener.local_addr().unwrap().port();
    let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_port = api_listener.local_addr().unwrap().port();
    std::env::set_var(
        "LOORS_SLACK_API_BASE",
        format!("http://127.0.0.1:{api_port}"),
    );

    // Stand-in for apps.connections.open.
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = api_listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            let ok = request.contains("authorization: bearer xapp-1-test");
            let body = if ok {
                json!({"ok": true, "url": format!("ws://127.0.0.1:{ws_port}/link")})
            } else {
                json!({"ok": false, "error": "invalid_auth"})
            }
            .to_string();
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    // Stand-in for the Slack WebSocket: sends hello, a message, a repeat of it (a retry) and one from a stranger.
    let (acks_tx, mut acks_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let (stream, _) = ws_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        ws.send(Message::Text(json!({"type": "hello"}).to_string()))
            .await
            .unwrap();
        for envelope in [
            slack_event("Ev-1", "C1", "U1", "<@UBOT> haz el informe"),
            slack_event("Ev-1", "C1", "U1", "<@UBOT> haz el informe"),
            slack_event("Ev-2", "C9", "U1", "<@UBOT> desde otro canal"),
        ] {
            ws.send(Message::Text(envelope.to_string())).await.unwrap();
        }
        while let Some(Ok(Message::Text(ack))) = ws.next().await {
            let _ = acks_tx.send(ack);
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        let graph = graph_with_trigger(HashMap::from([
            ("triggerType".into(), json!("slack")),
            ("slackAppToken".into(), json!("xapp-1-test")),
            ("slackAllowedChannels".into(), json!("C1")),
        ]));
        manager
            .start_workflow_service(
                "svc-slack".into(),
                graph,
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides::default(),
            )
            .await
            .unwrap();
        let mut acked = Vec::new();
        for _ in 0..3 {
            let ack = tokio::time::timeout(Duration::from_secs(10), acks_rx.recv())
                .await
                .expect("slack envelope was not acknowledged")
                .unwrap();
            acked.push(
                serde_json::from_str::<Value>(&ack).unwrap()["envelope_id"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        assert_eq!(
            acked,
            ["env-Ev-1", "env-Ev-1", "env-Ev-2"],
            "every envelope is acknowledged, allowed or not"
        );
        let done = wait_for_event(&store, "svc-slack", "done").await;
        assert_eq!(done.idempotency_key.as_deref(), Some("Ev-1"));
        store.flush();
        let all = store
            .list_trigger_events(Some("svc-slack"), None, 10, 0)
            .unwrap();
        assert_eq!(
            all.len(),
            1,
            "the retry and the stranger started nothing: {all:?}"
        );
        manager.stop_service("svc-slack");
    })
    .await;
    std::env::remove_var("LOORS_SLACK_API_BASE");
}

#[tokio::test]
async fn a_webhook_service_also_answers_through_the_shared_router() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let token = "r".repeat(40);
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        let graph = graph_with_trigger(HashMap::from([
            ("triggerType".into(), json!("webhook")),
            ("webhookHost".into(), json!("127.0.0.1")),
            ("webhookPort".into(), json!(port)),
            ("webhookToken".into(), json!(token)),
        ]));
        manager
            .start_workflow_service(
                "svc-routed".into(),
                graph,
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides::default(),
            )
            .await
            .unwrap();
        let request = |auth: Option<&str>| crate::gateway::ParsedRequest {
            method: "POST".into(),
            path: "/webhooks/svc-routed".into(),
            headers: auth
                .map(|a| HashMap::from([("authorization".to_string(), format!("Bearer {a}"))]))
                .unwrap_or_default(),
            body: b"{}".to_vec(),
            keep_alive: false,
        };
        let refused = manager
            .handle_http("svc-routed", &request(None))
            .await
            .unwrap();
        assert_eq!(refused.status, 401);
        let accepted = manager
            .handle_http("svc-routed", &request(Some(&token)))
            .await
            .unwrap();
        assert!(
            accepted.status == 200 || accepted.status == 202,
            "{}",
            accepted.status
        );
        assert!(manager
            .handle_http("nope", &request(Some(&token)))
            .await
            .is_none());
        wait_for_event(&store, "svc-routed", "done").await;
        manager.stop_service("svc-routed");
        assert!(manager
            .handle_http("svc-routed", &request(Some(&token)))
            .await
            .is_none());
        store.flush();
    })
    .await;
}

#[tokio::test]
async fn a_webhook_call_repeated_with_the_same_idempotency_key_runs_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let token = "t".repeat(40);
    crate::runstore::with_store(store.clone(), async {
        let manager = TriggerManager::default();
        let graph = graph_with_trigger(HashMap::from([
            ("triggerType".into(), json!("webhook")),
            ("webhookHost".into(), json!("127.0.0.1")),
            ("webhookPort".into(), json!(port)),
            ("webhookToken".into(), json!(token)),
        ]));
        manager
            .start_workflow_service(
                "svc-hook".into(),
                graph,
                RuntimeBackendKind::Cpu,
                EngineManager::default(),
                quiet_sink(),
                ServiceOverrides::default(),
            )
            .await
            .unwrap();
        let first = post_webhook(port, &token, Some("order-7"), "{}").await;
        assert!(
            first.contains("\"triggered\"") || first.contains("\"queued\""),
            "{first}"
        );
        let second = post_webhook(port, &token, Some("order-7"), "{}").await;
        assert!(
            second.contains("\"duplicate\"") && second.starts_with("HTTP/1.1 200"),
            "{second}"
        );
        let third = post_webhook(port, &token, None, "{}").await;
        assert!(!third.contains("duplicate"), "{third}");
        wait_for_event(&store, "svc-hook", "done").await;
        store.flush();
        assert_eq!(
            store
                .list_trigger_events(Some("svc-hook"), None, 10, 0)
                .unwrap()
                .len(),
            2
        );
        manager.stop_all();
    })
    .await;
}

fn signed(secret: &str, timestamp: Option<u64>, body: &[u8]) -> TriggerHttpRequest {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    if let Some(ts) = timestamp {
        mac.update(format!("{ts}.").as_bytes());
    }
    mac.update(body);
    TriggerHttpRequest {
        method: "POST".into(),
        path: "/trigger".into(),
        authorization: None,
        idempotency_key: None,
        signature: Some(format!(
            "sha256={}",
            hex::encode(mac.finalize().into_bytes())
        )),
        timestamp: timestamp.map(|t| t.to_string()),
        headers: HashMap::new(),
        body: body.to_vec(),
    }
}

#[test]
fn a_body_signature_is_accepted_only_with_the_right_secret_and_body() {
    let secret = "0123456789abcdef-secret";
    let ok = signed(secret, None, b"{\"order\":1}");
    assert!(verify_signature(secret, &ok));
    assert!(!verify_signature("another-secret-value", &ok));
    let mut tampered = ok;
    tampered.body = b"{\"order\":2}".to_vec();
    assert!(!verify_signature(secret, &tampered));
    let mut unsigned = signed(secret, None, b"x");
    unsigned.signature = None;
    assert!(!verify_signature(secret, &unsigned));
    let mut garbage = signed(secret, None, b"x");
    garbage.signature = Some("sha256=zz".into());
    assert!(!verify_signature(secret, &garbage));
}

#[test]
fn a_signed_timestamp_must_be_recent_and_be_part_of_the_signature() {
    let secret = "0123456789abcdef-secret";
    let now = now_epoch_secs();
    assert!(verify_signature(secret, &signed(secret, Some(now), b"hi")));
    assert!(verify_signature(
        secret,
        &signed(secret, Some(now - 120), b"hi")
    ));
    assert!(
        !verify_signature(secret, &signed(secret, Some(now - 3_600), b"hi")),
        "an old capture cannot be replayed"
    );
    // Moving the timestamp without re-signing, or dropping it from a timestamped signature, fails.
    let mut moved = signed(secret, Some(now - 3_600), b"hi");
    moved.timestamp = Some(now.to_string());
    assert!(!verify_signature(secret, &moved));
    let mut stripped = signed(secret, Some(now), b"hi");
    stripped.timestamp = None;
    assert!(!verify_signature(secret, &stripped));
}

#[test]
fn a_webhook_can_be_configured_with_a_signing_secret_instead_of_a_token() {
    let mut config = HashMap::from([
        ("triggerType".into(), json!("webhook")),
        (
            "webhookSigningSecret".into(),
            json!("0123456789abcdef-secret"),
        ),
    ]);
    match parse_trigger_config(&graph_with_trigger(config.clone()))
        .unwrap()
        .spec
    {
        TriggerSpec::Webhook {
            auth_token,
            signing_secret,
            ..
        } => assert_eq!(
            (auth_token.as_str(), signing_secret.as_deref()),
            ("", Some("0123456789abcdef-secret"))
        ),
        other => panic!("{other:?}"),
    }
    config.insert("webhookSigningSecret".into(), json!("short"));
    assert!(parse_trigger_config(&graph_with_trigger(config.clone())).is_err());
    config.remove("webhookSigningSecret");
    assert!(
        parse_trigger_config(&graph_with_trigger(config)).is_err(),
        "some credential is still required"
    );
}

#[tokio::test]
async fn a_signed_webhook_call_runs_and_an_unsigned_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let secret = "0123456789abcdef-secret";
    crate::runstore::with_store(store.clone(), async {
            let manager = TriggerManager::default();
            let graph = graph_with_trigger(HashMap::from([
                ("triggerType".into(), json!("webhook")),
                ("webhookHost".into(), json!("127.0.0.1")),
                ("webhookPort".into(), json!(port)),
                ("webhookSigningSecret".into(), json!(secret)),
            ]));
            manager
                .start_workflow_service("svc-signed".into(), graph, RuntimeBackendKind::Cpu, EngineManager::default(), quiet_sink(), ServiceOverrides::default())
                .await
                .unwrap();
            let body = "{}";
            let request = signed(secret, None, body.as_bytes());
            let send = |signature: Option<String>| async move {
                let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                let header = signature.map(|s| format!("X-Hub-Signature-256: {s}\r\n")).unwrap_or_default();
                let raw = format!("POST /trigger HTTP/1.1\r\nHost: x\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(raw.as_bytes()).await.unwrap();
                let mut response = String::new();
                socket.read_to_string(&mut response).await.unwrap();
                response
            };
            assert!(send(None).await.starts_with("HTTP/1.1 401"));
            assert!(send(Some("sha256=00".into())).await.starts_with("HTTP/1.1 401"));
            let accepted = send(request.signature.clone()).await;
            assert!(accepted.starts_with("HTTP/1.1 200") || accepted.starts_with("HTTP/1.1 202"), "{accepted}");
            manager.stop_all();
        })
        .await;
}
