//! Webhooks, their signatures and Slack messages.

use super::*;
use crate::engine::EngineManager;
use crate::hardware::RuntimeBackendKind;
use crate::triggers::http::{verify_signature, TriggerHttpRequest};
use crate::triggers::slack::{
    parse_slack_envelope, slack_sender_allowed, strip_slack_mentions, SlackMessage,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub(super) fn slack_event(event_id: &str, channel: &str, user: &str, text: &str) -> Value {
    json!({
        "envelope_id": format!("env-{event_id}"),
        "type": "events_api",
        "payload": {"event_id": event_id, "event": {"type": "app_mention", "user": user, "channel": channel, "text": text, "ts": "1700000000.000100"}}
    })
}

#[test]
pub(super) fn slack_envelopes_are_read_and_filtered() {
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
pub(super) fn slack_senders_must_match_every_configured_list() {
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
pub(super) fn a_slack_trigger_needs_an_app_token_and_an_allow_list() {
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
pub(super) async fn a_slack_message_over_socket_mode_starts_one_run_and_is_acknowledged() {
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
pub(super) async fn a_webhook_service_also_answers_through_the_shared_router() {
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
pub(super) async fn a_webhook_call_repeated_with_the_same_idempotency_key_runs_once() {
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

pub(super) fn signed(secret: &str, timestamp: Option<u64>, body: &[u8]) -> TriggerHttpRequest {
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
pub(super) fn a_body_signature_is_accepted_only_with_the_right_secret_and_body() {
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
pub(super) fn a_signed_timestamp_must_be_recent_and_be_part_of_the_signature() {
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
pub(super) fn a_webhook_can_be_configured_with_a_signing_secret_instead_of_a_token() {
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
pub(super) async fn a_signed_webhook_call_runs_and_an_unsigned_one_is_refused() {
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
