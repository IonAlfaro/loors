use super::parses_cron::{graph_with_trigger, quiet_sink};
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Answers every request with `status` and `body`; returns the address and how many came.
async fn serve(status: &'static str, body: &'static str) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    (url, count)
}

fn runtime(id: &str) -> (Arc<ServiceRuntime>, WorkflowGraph) {
    let graph = graph_with_trigger(HashMap::new());
    let spec = TriggerSpec::Telegram {
        bot_token: "t".into(),
        allowed_chat_ids: vec![],
        schedule: TelegramSchedule::default(),
    };
    let runtime = super::super::service_start::new_service_runtime(
        id,
        &spec,
        &graph,
        ConcurrencyPolicy::Skip,
        1,
        None,
    );
    (runtime, graph)
}

#[test]
fn one_failed_poll_is_no_problem_two_are_and_a_good_one_clears_it() {
    let (runtime, _) = runtime("poll-notes");
    runtime.note_poll(Err("down".into()));
    assert_eq!(runtime.snapshot().last_error, None);
    runtime.note_poll(Err("down".into()));
    assert_eq!(runtime.snapshot().last_error.as_deref(), Some("down"));
    runtime.note_poll(Ok(()));
    assert_eq!(runtime.snapshot().last_error, None);
}

#[tokio::test]
async fn a_refused_telegram_bot_waits_between_attempts() {
    let (url, requests) = serve(
        "401 Unauthorized",
        r#"{"ok":false,"error_code":401,"description":"Unauthorized"}"#,
    )
    .await;
    let (runtime, graph) = runtime("telegram-refused");
    let task = tokio::spawn(run_telegram_loop(
        url,
        "secret-token".into(),
        vec![],
        TelegramSchedule::default(),
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // It asks once and then waits.
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    runtime.stop();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("it stops while waiting")
        .unwrap();
}

#[tokio::test]
async fn telegram_failures_say_why_and_how_long_to_wait() {
    let client = reqwest::Client::new();
    let (url, _) = serve(
        "429 Too Many Requests",
        r#"{"ok":false,"description":"Too Many Requests","parameters":{"retry_after":17}}"#,
    )
    .await;
    let failed = telegram_updates(&client, &url, 0, 20).await.unwrap_err();
    assert!(failed.reason.contains("Too Many Requests"));
    assert_eq!(failed.retry_after, Some(Duration::from_secs(17)));

    let closed = "http://127.0.0.1:1/botsecret-token/getUpdates";
    let failed = telegram_updates(&client, closed, 0, 20).await.unwrap_err();
    assert!(!failed.reason.contains("secret-token"), "{}", failed.reason);
}

#[tokio::test]
async fn an_email_service_that_refuses_us_is_reported() {
    let (url, _) = serve("401 Unauthorized", "{}").await;
    let (runtime, graph) = runtime("email-refused");
    let task = tokio::spawn(run_email_poll_loop(
        url,
        None,
        1,
        vec![],
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    let mut problem = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        problem = runtime.snapshot().last_error;
        if problem.is_some() {
            break;
        }
    }
    runtime.stop();
    let _ = task.await;
    assert!(problem.is_some_and(|text| text.contains("401")));
}

#[tokio::test]
async fn a_mailbox_that_cannot_be_reached_is_reported() {
    let (runtime, graph) = runtime("imap-down");
    let imap = crate::email::ImapConfig {
        host: "127.0.0.1".into(),
        port: 1,
        tls: false,
        username: "me".into(),
        password: "pass".into(),
        connection: String::new(),
    };
    let task = tokio::spawn(run_email_imap_loop(
        imap,
        "INBOX".into(),
        "UNSEEN".into(),
        1,
        false,
        vec![],
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    let mut problem = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        problem = runtime.snapshot().last_error;
        if problem.is_some() {
            break;
        }
    }
    runtime.stop();
    let _ = task.await;
    assert!(problem.is_some());
}

#[tokio::test]
async fn telegram_messages_from_before_the_first_start_are_not_run() {
    let _ = std::fs::remove_file(checkpoint_path("telegram-first-start"));
    let (url, requests) = serve(
        "200 OK",
        r#"{"ok":true,"result":[{"update_id":41,"message":{"chat":{"id":5},"text":"old"}}]}"#,
    )
    .await;
    let (runtime, graph) = runtime("telegram-first-start");
    let task = tokio::spawn(run_telegram_loop(
        url,
        "secret-token".into(),
        vec!["5".into()],
        TelegramSchedule::default(),
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while load_checkpoint("telegram-first-start").telegram_offset != 42 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(requests.load(Ordering::SeqCst) >= 1);
    runtime.stop();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("it stops")
        .unwrap();
}

#[tokio::test]
async fn a_telegram_trigger_also_runs_on_its_own_when_its_time_comes() {
    let id = "telegram-schedule";
    let start = now_epoch_secs();
    save_checkpoint(
        id,
        &TriggerCheckpoint {
            telegram_offset: 7,
            last_fired_epoch: Some(start - 3601),
            ..Default::default()
        },
    );
    let (url, _) = serve("200 OK", r#"{"ok":true,"result":[]}"#).await;
    let (runtime, graph) = runtime(id);
    let task = tokio::spawn(run_telegram_loop(
        url,
        "secret-token".into(),
        vec!["5".into()],
        TelegramSchedule {
            minutes: 60,
            message: "/check".into(),
        },
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while runtime.total_runs.load(Ordering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Once, and the next one an hour later, also if Loors restarts meanwhile.
    assert_eq!(runtime.total_runs.load(Ordering::SeqCst), 1);
    assert!(load_checkpoint(id).last_fired_epoch.unwrap() >= start);
    runtime.stop();
    let _ = task.await;
}

#[tokio::test]
async fn an_email_refused_because_the_service_is_busy_may_be_sent_again() {
    let _ = std::fs::remove_file(checkpoint_path("email-busy"));
    let (runtime, graph) = runtime("email-busy");
    let token = "t".repeat(32);
    let endpoint = email_webhook_endpoint(
        token.clone(),
        vec![],
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    );
    let send = || {
        endpoint(TriggerHttpRequest {
            method: "POST".into(),
            path: "/email".into(),
            authorization: Some(format!("Bearer {token}")),
            idempotency_key: None,
            signature: None,
            timestamp: None,
            headers: HashMap::new(),
            body: json!({"message_id": "m-1", "from": "a@b.c", "subject": "s", "body": "b"})
                .to_string()
                .into_bytes(),
        })
    };
    runtime.active_runs.store(1, Ordering::SeqCst);
    assert_eq!(send().await.0, 409);
    runtime.active_runs.store(0, Ordering::SeqCst);
    let (status, answer) = send().await;
    assert_eq!(
        (status, answer["status"].as_str()),
        (200, Some("triggered"))
    );
    assert_eq!(send().await.1["status"], "duplicate");
}

#[tokio::test]
async fn a_webhook_refused_because_the_service_is_busy_may_be_sent_again_with_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    crate::runstore::with_store(store, async {
        let (runtime, graph) = runtime("webhook-busy");
        let send = || {
            dispatch_keyed(
                &runtime,
                graph.clone(),
                RuntimeBackendKind::Cpu,
                &EngineManager::default(),
                &quiet_sink(),
                Some("order-1"),
            )
            .unwrap()
        };
        runtime.active_runs.store(1, Ordering::SeqCst);
        assert!(matches!(send(), DispatchResult::Skipped));
        runtime.active_runs.store(0, Ordering::SeqCst);
        assert!(matches!(send(), DispatchResult::Started(_)));
        assert!(matches!(send(), DispatchResult::Duplicate(_)));
    })
    .await;
}

#[tokio::test]
async fn a_telegram_message_that_could_not_be_run_is_asked_for_again() {
    let cp = TriggerCheckpoint {
        telegram_offset: 41,
        ..Default::default()
    };
    save_checkpoint("telegram-held", &cp);
    let (url, requests) = serve(
        "200 OK",
        r#"{"ok":true,"result":[{"update_id":41,"message":{"chat":{"id":5},"photo":[],"caption":"hi"}}]}"#,
    )
    .await;
    // A queue service with no queue, and no history: the message cannot be handed over.
    let graph = graph_with_trigger(HashMap::new());
    let spec = TriggerSpec::Telegram {
        bot_token: "t".into(),
        allowed_chat_ids: vec![],
        schedule: TelegramSchedule::default(),
    };
    let runtime = super::super::service_start::new_service_runtime(
        "telegram-held",
        &spec,
        &graph,
        ConcurrencyPolicy::Queue,
        1,
        None,
    );
    let task = tokio::spawn(run_telegram_loop(
        url,
        "secret-token".into(),
        vec!["5".into()],
        TelegramSchedule::default(),
        runtime.clone(),
        graph,
        RuntimeBackendKind::Cpu,
        EngineManager::default(),
        quiet_sink(),
    ));
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(load_checkpoint("telegram-held").telegram_offset, 41);
    runtime.stop();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("it stops")
        .unwrap();
}

#[tokio::test]
async fn a_slack_connection_that_goes_silent_is_dropped() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let _open = tokio_tungstenite::accept_async(socket).await.unwrap();
        std::future::pending::<()>().await;
    });
    let (runtime, graph) = runtime("slack-silent");
    let (channels, engine, sink) = (["C1".into()], EngineManager::default(), quiet_sink());
    let session = run_slack_session(
        &url,
        None,
        &channels,
        &[],
        &runtime,
        &graph,
        &RuntimeBackendKind::Cpu,
        &engine,
        &sink,
    );
    let ended = tokio::time::timeout(Duration::from_secs(5), session)
        .await
        .expect("it does not wait for ever");
    assert!(ended.is_err_and(|reason| reason.contains("stopped answering")));
}

#[tokio::test]
async fn events_waiting_in_a_stopped_service_go_back_to_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    crate::runstore::with_store(store.clone(), async {
        let (runtime, graph) = runtime("queue-stop");
        let (tx, rx) = mpsc::channel(8);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let event = store
                .enqueue_trigger_event("queue-stop", "webhook", None, "{}", 1)
                .unwrap();
            tx.try_send((graph.clone(), Some(event.id.clone())))
                .unwrap();
            ids.push(event.id);
        }
        runtime.stop();
        super::super::service_start::run_queued_events(
            runtime,
            RuntimeBackendKind::Cpu,
            EngineManager::default(),
            quiet_sink(),
            rx,
        )
        .await;
        for id in ids {
            let event = store.get_trigger_event(&id).unwrap().unwrap();
            assert_eq!((event.status.as_str(), event.attempts), ("queued", 0));
        }
    })
    .await;
}
