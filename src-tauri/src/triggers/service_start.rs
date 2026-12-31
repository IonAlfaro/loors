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

        let (queue_tx, queue_rx) = if concurrency == ConcurrencyPolicy::Queue {
            let (tx, rx) = mpsc::channel::<(WorkflowGraph, Option<String>)>(SERVICE_QUEUE_CAPACITY);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let runtime = new_service_runtime(
            &service_id,
            &spec,
            &graph,
            concurrency,
            max_concurrent,
            queue_tx,
        );

        // Pre-bind TCP listener before registering service so bind errors fail fast cleanly.
        let listener_opt = bind_trigger_listener(&spec).await?;

        let launch = ServiceLaunch {
            runtime: runtime.clone(),
            graph,
            backend,
            engine,
            emit,
        };
        if let Some(rx) = queue_rx {
            launch.spawn_queue_worker(rx);
        }

        if let Ok(mut guard) = self.services.lock() {
            // Another start of the same service may have finished while this one waited for its port.
            if let Some(other) = guard.insert(service_id.clone(), runtime.clone()) {
                other.stop();
            }
        }
        if crate::runstore::enabled() {
            spawn_async(run_event_dispatcher(
                runtime.clone(),
                launch.backend.clone(),
                launch.engine.clone(),
                launch.emit.clone(),
            ));
        }

        let snap = runtime.snapshot();

        if run_immediately {
            launch.dispatch();
        }
        launch.start_trigger(spec, listener_opt, run_immediately);

        Ok(snap)
    }
}

pub(super) fn new_service_runtime(
    service_id: &str,
    spec: &TriggerSpec,
    graph: &WorkflowGraph,
    concurrency: ConcurrencyPolicy,
    max_concurrent: usize,
    queue_tx: Option<mpsc::Sender<(WorkflowGraph, Option<String>)>>,
) -> Arc<ServiceRuntime> {
    let webhook_port = match spec {
        TriggerSpec::Webhook { port, .. } | TriggerSpec::EmailWebhook { port, .. } => Some(*port),
        _ => None,
    };
    let interval_minutes = match spec {
        TriggerSpec::Interval { minutes, .. } => Some(*minutes),
        _ => None,
    };
    let parallel_sem = (concurrency == ConcurrencyPolicy::Parallel)
        .then(|| Arc::new(Semaphore::new(max_concurrent.clamp(1, 32))));
    Arc::new(ServiceRuntime {
        id: service_id.to_string(),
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
        poll_failures: Mutex::new((0, String::new())),
        run_seq: Arc::new(AtomicU64::new(0)),
        queue_tx: Mutex::new(queue_tx),
        max_attempts: trigger_max_attempts(graph),
        parallel_sem,
        endpoint: Mutex::new(None),
    })
}

/// The listener a webhook-style trigger serves on, if it has a port to bind.
async fn bind_trigger_listener(spec: &TriggerSpec) -> Result<Option<TcpListener>, String> {
    match spec {
        TriggerSpec::Webhook { host, port, .. } | TriggerSpec::EmailWebhook { host, port, .. }
            if *port > 0 =>
        {
            let addr = format!("{host}:{port}");
            // A new version of a running service starts as the old one stops; the old listener
            // is let go by its own task a moment later, so a port still in use is tried again.
            let mut attempts = 0;
            loop {
                match TcpListener::bind(&addr).await {
                    Ok(listener) => return Ok(Some(listener)),
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && attempts < 30 => {
                        attempts += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    Err(e) => {
                        return Err(format!("Failed to bind trigger listener on {addr}: {e}"))
                    }
                }
            }
        }
        _ => Ok(None),
    }
}

/// Runs the events of a `queue` service one after another until the service stops. The events still
/// waiting then go back to the store, where the service finds them when it starts again.
pub(super) async fn run_queued_events(
    runtime: Arc<ServiceRuntime>,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
    mut rx: mpsc::Receiver<(WorkflowGraph, Option<String>)>,
) {
    let give_back = |event: Option<String>| {
        if let Some(id) = event {
            crate::runstore::trigger_requeue(&id, 0, "The service stopped before running it.");
        }
    };
    while let Some((graph, event)) = rx.recv().await {
        if runtime.stop_flag.load(Ordering::SeqCst) {
            give_back(event);
            break;
        }
        match start_run_tracked(
            &runtime,
            graph,
            backend.clone(),
            &engine,
            &emit,
            event.as_deref(),
        ) {
            Ok((_, done_rx)) => {
                tokio::select! {
                    _ = done_rx => {}
                    _ = runtime.stop_notify.notified() => break,
                }
            }
            Err(err) => {
                if let Some(id) = &event {
                    crate::runstore::trigger_requeue(id, 5_000, &err);
                }
            }
        }
    }
    rx.close();
    while let Some((_, event)) = rx.recv().await {
        give_back(event);
    }
}

/// Everything a trigger's background task needs to start runs of its workflow.
struct ServiceLaunch {
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
}

impl ServiceLaunch {
    /// Starts one run now, following the service's concurrency policy.
    fn dispatch(&self) {
        let _ = dispatch_service_event(
            &self.runtime,
            self.graph.clone(),
            self.backend.clone(),
            &self.engine,
            &self.emit,
        );
    }

    /// Runs the events of a `queue` service one after another.
    fn spawn_queue_worker(&self, rx: mpsc::Receiver<(WorkflowGraph, Option<String>)>) {
        spawn_async(run_queued_events(
            self.runtime.clone(),
            self.backend.clone(),
            self.engine.clone(),
            self.emit.clone(),
            rx,
        ));
    }

    /// Starts the background task that waits for this trigger's events.
    fn start_trigger(
        self,
        spec: TriggerSpec,
        listener: Option<TcpListener>,
        run_immediately: bool,
    ) {
        match spec {
            TriggerSpec::Webhook {
                auth_token,
                signing_secret,
                signature_scheme,
                ..
            } => self.serve_endpoint(listener, |l| {
                webhook_endpoint(
                    auth_token,
                    signing_secret,
                    signature_scheme,
                    l.runtime,
                    l.graph,
                    l.backend,
                    l.engine,
                    l.emit,
                )
            }),
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    self.dispatch();
                }
                self.spawn_interval(minutes);
            }
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    self.dispatch();
                }
                self.spawn_cron(schedule);
            }
            TriggerSpec::Slack {
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
            } => spawn_async(run_slack_loop(
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
                self.runtime,
                self.graph,
                self.backend,
                self.engine,
                self.emit,
            )),
            TriggerSpec::Telegram {
                bot_token,
                allowed_chat_ids,
                schedule,
            } => spawn_async(run_telegram_loop(
                format!("https://api.telegram.org/bot{bot_token}/getUpdates"),
                bot_token,
                allowed_chat_ids,
                schedule,
                self.runtime,
                self.graph,
                self.backend,
                self.engine,
                self.emit,
            )),
            TriggerSpec::EmailWebhook {
                auth_token,
                allowed_senders,
                ..
            } => self.serve_endpoint(listener, |l| {
                email_webhook_endpoint(
                    auth_token,
                    allowed_senders,
                    l.runtime,
                    l.graph,
                    l.backend,
                    l.engine,
                    l.emit,
                )
            }),
            TriggerSpec::EmailPollApi {
                url,
                auth_token,
                poll_seconds,
                allowed_senders,
            } => spawn_async(run_email_poll_loop(
                url,
                auth_token,
                poll_seconds,
                allowed_senders,
                self.runtime,
                self.graph,
                self.backend,
                self.engine,
                self.emit,
            )),
            TriggerSpec::EmailImap {
                imap,
                mailbox,
                search_query,
                poll_seconds,
                mark_seen,
                allowed_senders,
            } => spawn_async(run_email_imap_loop(
                imap,
                mailbox,
                search_query,
                poll_seconds,
                mark_seen,
                allowed_senders,
                self.runtime,
                self.graph,
                self.backend,
                self.engine,
                self.emit,
            )),
        }
    }

    /// Registers the HTTP handler a webhook-style trigger answers with and serves it.
    fn serve_endpoint(self, listener: Option<TcpListener>, build: impl FnOnce(Self) -> Endpoint) {
        let rt = self.runtime.clone();
        let endpoint = build(self);
        rt.set_endpoint(endpoint.clone());
        if let Some(listener) = listener {
            spawn_async(run_endpoint_listener(listener, rt, endpoint));
        }
    }

    fn spawn_interval(self, minutes: u64) {
        spawn_async(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(minutes * 60));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            while !self.runtime.stop_flag.load(Ordering::SeqCst) {
                tokio::select! {
                    _ = ticker.tick() => {
                        if self.runtime.stop_flag.load(Ordering::SeqCst) { break; }
                        self.dispatch();
                    }
                    _ = self.runtime.stop_notify.notified() => break,
                }
            }
        });
    }

    fn spawn_cron(self, schedule: cron::CronSchedule) {
        spawn_async(async move {
            let rt = &self.runtime;
            let mut cp = load_checkpoint(&rt.id);
            while !rt.stop_flag.load(Ordering::SeqCst) {
                let now = now_epoch_secs();
                let Some(next_ts) = schedule.next_after(now) else {
                    break;
                };
                while let Some(pause) = cron_pause(next_ts, now_epoch_secs()) {
                    if rt.stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(pause) => {}
                        _ = rt.stop_notify.notified() => break,
                    }
                }
                if rt.stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                if cp.last_fired_epoch == Some(next_ts) {
                    continue;
                }
                cp.last_fired_epoch = Some(next_ts);
                save_checkpoint(&rt.id, &cp);
                self.dispatch();
            }
        });
    }
}

/// How long to sleep before looking at the clock again, or `None` when it is time. Never long: a
/// sleep does not count the time the computer is suspended, nor a change of its clock.
fn cron_pause(next: u64, now: u64) -> Option<Duration> {
    (now < next).then(|| Duration::from_secs((next - now).min(30)))
}

#[cfg(test)]
#[test]
fn a_schedule_looks_at_the_clock_often_and_fires_when_it_is_past() {
    assert_eq!(cron_pause(1_000, 990), Some(Duration::from_secs(10)));
    assert_eq!(cron_pause(100_000, 1_000), Some(Duration::from_secs(30)));
    assert_eq!(cron_pause(1_000, 1_000), None);
    assert_eq!(cron_pause(1_000, 9_000), None);
}

#[cfg(test)]
#[tokio::test]
async fn a_port_let_go_a_moment_later_is_still_taken() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let spec = TriggerSpec::Webhook {
        host: "127.0.0.1".into(),
        port,
        auth_token: String::new(),
        signing_secret: None,
        signature_scheme: super::http::SignatureScheme::Loors,
    };
    // The old version's listener goes away while the new one is starting.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        drop(held);
    });
    let listener = bind_trigger_listener(&spec).await.unwrap();
    assert!(listener.is_some());
}
