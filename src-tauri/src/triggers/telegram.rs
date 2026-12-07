use super::*;

pub(super) async fn run_telegram_loop(
    bot_token: String,
    allowed_chat_ids: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()
        .unwrap_or_default();
    let base_url = format!("https://api.telegram.org/bot{bot_token}/getUpdates");
    let mut cp = load_checkpoint(&runtime.id);
    let mut offset = cp.telegram_offset;

    // Drain stale updates only on first boot when no persisted checkpoint exists yet.
    if offset == 0 {
        if let Ok(resp) = client
            .get(&base_url)
            .query(&[("timeout", "0"), ("limit", "50")])
            .send()
            .await
        {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val.get("result").and_then(Value::as_array) {
                    for u in arr {
                        if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                            offset = offset.max(uid + 1);
                        }
                    }
                    if offset > 0 {
                        cp.telegram_offset = offset;
                        save_checkpoint(&runtime.id, &cp);
                    }
                }
            }
        }
    }

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let req = client
            .get(&base_url)
            .query(&[("timeout", "20"), ("offset", &offset.to_string())])
            .send();

        let resp_res = tokio::select! {
            r = req => r,
            _ = runtime.stop_notify.notified() => break,
        };

        let Ok(resp) = resp_res else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
                _ = runtime.stop_notify.notified() => break,
            }
        };
        let Ok(val) = resp.json::<Value>().await else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                _ = runtime.stop_notify.notified() => break,
            }
        };
        let Some(arr) = val.get("result").and_then(Value::as_array) else {
            continue;
        };

        let mut offset_changed = false;
        for u in arr {
            if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                if uid + 1 > offset {
                    offset = uid + 1;
                    offset_changed = true;
                }
            }
            let Some(msg) = u.get("message") else {
                continue;
            };
            let chat_id = msg
                .pointer("/chat/id")
                .and_then(Value::as_i64)
                .map(|i| i.to_string())
                .unwrap_or_default();
            let text = msg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if text.is_empty() || chat_id.is_empty() {
                continue;
            }
            if !allowed_chat_ids.iter().any(|allowed| allowed == &chat_id) {
                continue;
            }

            let mut run_graph = graph.clone();
            if let Some(trig) = run_graph
                .nodes
                .iter_mut()
                .find(|n| n.data.kind == "trigger")
            {
                let existing = trig
                    .data
                    .config
                    .get("payloadTemplate")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let merged =
                    if existing.trim().is_empty() || existing.trim() == "Automatic run on event" {
                        text.clone()
                    } else if existing.contains("{{payload}}") {
                        existing.replace("{{payload}}", &text)
                    } else {
                        format!("{}\n\n[Telegram]:\n{text}", existing.trim())
                    };
                trig.data
                    .config
                    .insert("payloadTemplate".to_string(), Value::String(merged));
                trig.data
                    .config
                    .insert("lastChatId".to_string(), Value::String(chat_id.clone()));
            }
            for n in run_graph.nodes.iter_mut() {
                if n.data.kind == "notify" {
                    let has_chat = n
                        .data
                        .config
                        .get("chatId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_chat {
                        n.data
                            .config
                            .insert("chatId".to_string(), Value::String(chat_id.clone()));
                    }
                    let has_tok = n
                        .data
                        .config
                        .get("botToken")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_tok {
                        n.data
                            .config
                            .insert("botToken".to_string(), Value::String(bot_token.clone()));
                    }
                }
            }

            let _ = dispatch_service_event(&runtime, run_graph, backend.clone(), &engine, &emit);
        }

        if offset_changed {
            cp.telegram_offset = offset;
            save_checkpoint(&runtime.id, &cp);
        }
    }
}
