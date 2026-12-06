use super::*;

impl TriggerManager {
    /// Starts a workflow's embedded `trigger` node as an independent managed service.
    pub async fn start_workflow_service(
        &self,
        service_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        engine: EngineManager,
        emit: TriggerEventSink,
        overrides: ServiceOverrides,
    ) -> Result<TriggerServiceStatus, String> {
        validate_workflow_graph(&graph)?;
        let parsed = parse_trigger_config(&graph)?;
        let concurrency = overrides.concurrency.unwrap_or(parsed.concurrency);
        let max_concurrent = overrides
            .max_concurrent
            .unwrap_or(parsed.max_concurrent)
            .clamp(1, 32);

        self.start_spec(
            service_id,
            parsed.spec,
            concurrency,
            max_concurrent,
            overrides.run_immediately,
            graph,
            backend,
            engine,
            emit,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_spec(
        &self,
        service_id: String,
        spec: TriggerSpec,
        concurrency: ConcurrencyPolicy,
        max_concurrent: usize,
        run_immediately: bool,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        engine: EngineManager,
        emit: TriggerEventSink,
    ) -> Result<TriggerServiceStatus, String> {
        self.stop_service(&service_id);

        let webhook_port = match &spec {
            TriggerSpec::Webhook { port, .. } | TriggerSpec::EmailWebhook { port, .. } => {
                Some(*port)
            }
            _ => None,
        };
        let interval_minutes = match &spec {
            TriggerSpec::Interval { minutes, .. } => Some(*minutes),
            _ => None,
        };

        let (queue_tx, queue_rx) = if concurrency == ConcurrencyPolicy::Queue {
            let (tx, rx) = mpsc::channel::<(WorkflowGraph, Option<String>)>(SERVICE_QUEUE_CAPACITY);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let parallel_sem = (concurrency == ConcurrencyPolicy::Parallel)
            .then(|| Arc::new(Semaphore::new(max_concurrent.clamp(1, 32))));

        let runtime = Arc::new(ServiceRuntime {
            id: service_id.clone(),
            workflow_name: graph.name.clone(),
            trigger_type: spec.kind_name().to_string(),
            detail: spec.describe(),
            concurrency,
            webhook_port,
            interval_minutes,
            stop_flag: Arc::new(AtomicBool::new(false)),
            stop_notify: Arc::new(Notify::new()),
            active_runs: Arc::new(AtomicUsize::new(0)),
            total_runs: Arc::new(AtomicU64::new(0)),
            failed_runs: Arc::new(AtomicU64::new(0)),
            last_triggered_at: Arc::new(Mutex::new(None)),
            run_seq: Arc::new(AtomicU64::new(0)),
            queue_tx: Mutex::new(queue_tx),
            max_attempts: trigger_max_attempts(&graph),
            parallel_sem,
            endpoint: Mutex::new(None),
        });

        // Pre-bind TCP listener before registering service so bind errors fail fast cleanly.
        let listener_opt = match &spec {
            TriggerSpec::Webhook { host, port, .. }
            | TriggerSpec::EmailWebhook { host, port, .. }
                if *port > 0 =>
            {
                let addr = format!("{host}:{port}");
                let listener = TcpListener::bind(&addr)
                    .await
                    .map_err(|e| format!("Failed to bind trigger listener on {addr}: {e}"))?;
                Some(listener)
            }
            _ => None,
        };

        if let Some(mut rx) = queue_rx {
            let rt_q = runtime.clone();
            let eng_q = engine.clone();
            let emit_q = emit.clone();
            let be_q = backend.clone();
            spawn_async(async move {
                while let Some((next_graph, next_event)) = rx.recv().await {
                    if rt_q.stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    match start_run_tracked(
                        &rt_q,
                        next_graph,
                        be_q.clone(),
                        &eng_q,
                        &emit_q,
                        next_event.as_deref(),
                    ) {
                        Ok((_, done_rx)) => {
                            tokio::select! {
                                _ = done_rx => {}
                                _ = rt_q.stop_notify.notified() => break,
                            }
                        }
                        Err(err) => {
                            if let Some(id) = &next_event {
                                crate::runstore::trigger_requeue(id, 5_000, &err);
                            }
                        }
                    }
                }
            });
        }

        if let Ok(mut guard) = self.services.lock() {
            guard.insert(service_id.clone(), runtime.clone());
        }
        if crate::runstore::enabled() {
            spawn_async(run_event_dispatcher(
                runtime.clone(),
                backend.clone(),
                engine.clone(),
                emit.clone(),
            ));
        }

        let snap = runtime.snapshot();

        if run_immediately {
            let _ =
                dispatch_service_event(&runtime, graph.clone(), backend.clone(), &engine, &emit);
        }

        match spec {
            TriggerSpec::Webhook {
                auth_token,
                signing_secret,
                signature_scheme,
                ..
            } => {
                let rt = runtime.clone();
                let endpoint = webhook_endpoint(
                    auth_token,
                    signing_secret,
                    signature_scheme,
                    rt.clone(),
                    graph,
                    backend,
                    engine,
                    emit,
                );
                rt.set_endpoint(endpoint.clone());
                if let Some(listener) = listener_opt {
                    spawn_async(run_endpoint_listener(listener, rt, endpoint));
                }
            }
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    let _ = dispatch_service_event(
                        &runtime,
                        graph.clone(),
                        backend.clone(),
                        &engine,
                        &emit,
                    );
                }
                let rt = runtime.clone();
                spawn_async(async move {
                    let mut ticker = tokio::time::interval(Duration::from_secs(minutes * 60));
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    ticker.tick().await;
                    while !rt.stop_flag.load(Ordering::SeqCst) {
                        tokio::select! {
                            _ = ticker.tick() => {
                                if rt.stop_flag.load(Ordering::SeqCst) { break; }
                                let _ = dispatch_service_event(&rt, graph.clone(), backend.clone(), &engine, &emit);
                            }
                            _ = rt.stop_notify.notified() => break,
                        }
                    }
                });
            }
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    let _ = dispatch_service_event(
                        &runtime,
                        graph.clone(),
                        backend.clone(),
                        &engine,
                        &emit,
                    );
                }
                let rt = runtime.clone();
                spawn_async(async move {
                    let mut cp = load_checkpoint(&rt.id);
                    while !rt.stop_flag.load(Ordering::SeqCst) {
                        let now = now_epoch_secs();
                        let Some(next_ts) = schedule.next_after(now) else {
                            break;
                        };
                        let wait_secs = next_ts.saturating_sub(now).max(1);
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                            _ = rt.stop_notify.notified() => break,
                        }
                        if rt.stop_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        if cp.last_fired_epoch == Some(next_ts) {
                            continue;
                        }
                        cp.last_fired_epoch = Some(next_ts);
                        save_checkpoint(&rt.id, &cp);
                        let _ = dispatch_service_event(
                            &rt,
                            graph.clone(),
                            backend.clone(),
                            &engine,
                            &emit,
                        );
                    }
                });
            }
            TriggerSpec::Slack {
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_slack_loop(
                        app_token,
                        bot_token,
                        allowed_channels,
                        allowed_users,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::Telegram {
                bot_token,
                allowed_chat_ids,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_telegram_loop(
                        bot_token,
                        allowed_chat_ids,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::EmailWebhook {
                auth_token,
                allowed_senders,
                ..
            } => {
                let rt = runtime.clone();
                let endpoint = email_webhook_endpoint(
                    auth_token,
                    allowed_senders,
                    rt.clone(),
                    graph,
                    backend,
                    engine,
                    emit,
                );
                rt.set_endpoint(endpoint.clone());
                if let Some(listener) = listener_opt {
                    spawn_async(run_endpoint_listener(listener, rt, endpoint));
                }
            }
            TriggerSpec::EmailPollApi {
                url,
                auth_token,
                poll_seconds,
                allowed_senders,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_email_poll_loop(
                        url,
                        auth_token,
                        poll_seconds,
                        allowed_senders,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
            TriggerSpec::EmailImap {
                imap,
                mailbox,
                search_query,
                poll_seconds,
                mark_seen,
                allowed_senders,
            } => {
                let rt = runtime.clone();
                spawn_async(async move {
                    run_email_imap_loop(
                        imap,
                        mailbox,
                        search_query,
                        poll_seconds,
                        mark_seen,
                        allowed_senders,
                        rt,
                        graph,
                        backend,
                        engine,
                        emit,
                    )
                    .await;
                });
            }
        }

        Ok(snap)
    }
}
