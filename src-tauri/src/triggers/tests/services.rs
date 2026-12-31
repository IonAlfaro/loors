//! Trigger settings, services running at once and the durable event queue.

use super::*;
use crate::engine::types::NodeKind;
use crate::engine::types::{EngineEvent, RunOutcomeKind};
use crate::engine::types::{GraphEdge, GraphNode, GraphNodeData};
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::triggers::http::{SignatureScheme, TriggerHttpRequest};
use crate::triggers::payload::{parse_email_json, sender_allowed};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub(super) fn graph_with_trigger(config: HashMap<String, Value>) -> WorkflowGraph {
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
pub(super) fn parses_cron_email_and_telegram_trigger_configs() {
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

    let watching_tg = graph_with_trigger(HashMap::from([
        ("triggerType".into(), json!("telegram")),
        ("botToken".into(), json!("123:abc")),
        ("allowedChatId".into(), json!("5")),
        ("scheduleMinutes".into(), json!(360)),
    ]));
    let spec = parse_trigger_config(&watching_tg).unwrap().spec;
    assert_eq!(spec.describe(), "telegram (1 chat(s), and every 360m)");
}

#[test]
pub(super) fn email_sender_allowlist_and_json_parser_handle_standard_and_graph_payloads() {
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
pub(super) async fn multiple_independent_services_run_concurrently_without_cancelling_each_other() {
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

pub(super) fn failing_graph(max_attempts: Option<u64>) -> WorkflowGraph {
    let mut config = HashMap::from([
        ("triggerType".into(), json!("interval")),
        ("intervalMinutes".into(), json!(60)),
    ]);
    if let Some(n) = max_attempts {
        config.insert("maxAttempts".into(), json!(n));
    }
    let mut graph = graph_with_trigger(config);
    // An HTTP node without a URL fails the run.
    graph.nodes[1].data.kind = NodeKind::HttpRequest;
    graph.nodes[1].data.config =
        HashMap::from([("url".into(), json!("")), ("method".into(), json!("GET"))]);
    graph
}

pub(super) async fn wait_for_event(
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

pub(super) fn quiet_sink() -> TriggerEventSink {
    Arc::new(|_tab, _ev| {})
}

#[tokio::test]
pub(super) async fn every_event_is_stored_and_a_finished_run_closes_it() {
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
pub(super) async fn a_failed_event_waits_in_the_dead_letter_queue_until_it_is_retried() {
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
pub(super) async fn the_trigger_node_sets_how_many_attempts_an_event_gets() {
    assert_eq!(trigger_max_attempts(&failing_graph(None)), 1);
    assert_eq!(trigger_max_attempts(&failing_graph(Some(4))), 4);
    assert_eq!(trigger_max_attempts(&failing_graph(Some(99))), 10);
}

pub(super) async fn post_webhook(port: u16, token: &str, key: Option<&str>, body: &str) -> String {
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

pub(super) fn hmac_hex(secret: &str, signed: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signed);
    hex::encode(mac.finalize().into_bytes())
}

pub(super) fn with_headers(body: &[u8], headers: &[(&str, String)]) -> TriggerHttpRequest {
    let mut req = signed("unused-secret-value", None, body);
    req.signature = None;
    req.headers = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    req
}

#[test]
pub(super) fn provider_signature_schemes_verify_what_each_sender_actually_sends() {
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
pub(super) fn signature_modes_are_validated_when_the_trigger_is_read() {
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
pub(super) async fn a_webhook_without_a_port_is_served_only_by_the_router() {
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
