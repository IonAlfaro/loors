//! Starts a trigger service: its listener or loop, its queue and its schedule.

use super::config::parse_trigger_config;
use super::cron;
use super::email_loops::{
    email_webhook_endpoint, run_email_imap_loop, run_email_poll_loop, ImapSource,
};
use super::http::{run_endpoint_listener, webhook_endpoint, Endpoint};
use super::manager::{
    dispatch_keyed, run_event_dispatcher, spawn_async, start_run_tracked, RunTarget, Service,
    TriggerManager,
};
use super::slack::run_slack_loop;
use super::telegram::run_telegram_loop;
use super::types::{
    load_checkpoint, now_epoch_secs, save_checkpoint, trigger_max_attempts, ConcurrencyPolicy,
    ServiceOverrides, ServiceRuntime, TriggerEventSink, TriggerServiceStatus, TriggerSpec,
    SERVICE_QUEUE_CAPACITY,
};
use crate::engine::executor::validate_workflow_graph;
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify, Semaphore};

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
            (concurrency, max_concurrent),
            overrides.run_immediately,
            RunTarget {
                graph,
                backend,
                engine,
                emit,
            },
        )
        .await
    }

    /// Replaces the service with that id, if there is one, and starts waiting for its events.
    pub(super) async fn start_spec(
        &self,
        service_id: String,
        spec: TriggerSpec,
        (concurrency, max_concurrent): (ConcurrencyPolicy, usize),
        run_immediately: bool,
        target: RunTarget,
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
            &target.graph,
            concurrency,
            max_concurrent,
            queue_tx,
        );

        // Pre-bind TCP listener before registering service so bind errors fail fast cleanly.
        let listener_opt = bind_trigger_listener(&spec).await?;

        let service = Service {
            runtime: runtime.clone(),
            target,
        };
        if let Some(rx) = queue_rx {
            spawn_async(run_queued_events(service.clone(), rx));
        }

        if let Ok(mut guard) = self.services.lock() {
            // Another start of the same service may have finished while this one waited for its port.
            if let Some(other) = guard.insert(service_id.clone(), runtime.clone()) {
                other.stop();
            }
        }
        if crate::runstore::enabled() {
            spawn_async(run_event_dispatcher(service.clone()));
        }

        let snap = runtime.snapshot();

        if run_immediately {
            service.dispatch_scheduled();
        }
        service.start_trigger(spec, listener_opt, run_immediately);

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
    service: Service,
    mut rx: mpsc::Receiver<(WorkflowGraph, Option<String>)>,
) {
    let runtime = &service.runtime;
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
        match start_run_tracked(&service, graph, event.as_deref()) {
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

impl Service {
    /// Starts one run now, with nothing to add to the graph, following the concurrency policy.
    fn dispatch_scheduled(&self) {
        let _ = dispatch_keyed(self, self.target.graph.clone(), None);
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
            } => self.serve_endpoint(listener, |service| {
                webhook_endpoint(auth_token, signing_secret, signature_scheme, service)
            }),
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    self.dispatch_scheduled();
                }
                self.spawn_interval(minutes);
            }
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            } => {
                if run_on_start && !run_immediately {
                    self.dispatch_scheduled();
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
                self,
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
                self,
            )),
            TriggerSpec::EmailWebhook {
                auth_token,
                allowed_senders,
                ..
            } => self.serve_endpoint(listener, |service| {
                email_webhook_endpoint(auth_token, allowed_senders, service)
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
                self,
            )),
            TriggerSpec::EmailImap {
                imap,
                mailbox,
                search_query,
                poll_seconds,
                mark_seen,
                allowed_senders,
            } => spawn_async(run_email_imap_loop(
                ImapSource {
                    imap,
                    mailbox,
                    search_query,
                    mark_seen,
                },
                poll_seconds,
                allowed_senders,
                self,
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
                        self.dispatch_scheduled();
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
                self.dispatch_scheduled();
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
