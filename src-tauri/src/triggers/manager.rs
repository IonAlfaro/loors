#![allow(unused_imports)]

use self::email_loops::*;
use self::payload::*;
use self::telegram::*;
use super::*;
use crate::engine::executor::{expand_env_vars, validate_workflow_graph};
use crate::engine::types::{EngineEvent, RunOutcomeKind};
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify, Semaphore};

#[derive(Clone, Default)]
pub struct TriggerManager {
    pub(super) services: Arc<Mutex<HashMap<String, Arc<ServiceRuntime>>>>,
}

pub(super) enum DispatchResult {
    Started(String),
    Queued,
    Skipped,
    /// The idempotency key was already seen: nothing new was started (holds the stored event id).
    Duplicate(String),
}

pub(super) fn spawn_async<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    // Tests give each case its own history; tasks spawned from a test must write to the same one.
    #[cfg(test)]
    let fut = {
        let store = crate::runstore::current_override();
        async move {
            match store {
                Some(store) => crate::runstore::with_store(store, fut).await,
                None => fut.await,
            }
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        #[cfg(feature = "desktop")]
        {
            tauri::async_runtime::spawn(fut);
        }
        #[cfg(not(feature = "desktop"))]
        {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(fut);
                }
            });
        }
    }
}

pub(super) fn start_run_tracked(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    event_id: Option<&str>,
) -> Result<(String, tokio::sync::oneshot::Receiver<()>), String> {
    let seq = runtime.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let tab_id = format!("svc:{}:run:{seq}", runtime.id);
    runtime.active_runs.fetch_add(1, Ordering::SeqCst);
    runtime.total_runs.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut ts) = runtime.last_triggered_at.lock() {
        *ts = Some(now_epoch_secs());
    }

    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let done_tx_cell = Arc::new(Mutex::new(Some(done_tx)));
    let finished_once = Arc::new(AtomicBool::new(false));
    let active_ref = runtime.active_runs.clone();
    let failed_ref = runtime.failed_runs.clone();
    let emit_clone = emit.clone();
    let emit_tab = tab_id.clone();

    let res = engine.start_run_in_tab(Some(tab_id), graph, backend, None, move |ev| {
        if let EngineEvent::RunFinished { ref outcome, .. } = ev {
            if !finished_once.swap(true, Ordering::SeqCst) {
                active_ref.fetch_sub(1, Ordering::SeqCst);
                if matches!(outcome, RunOutcomeKind::Failed | RunOutcomeKind::Exhausted) {
                    failed_ref.fetch_add(1, Ordering::SeqCst);
                }
                if let Ok(mut guard) = done_tx_cell.lock() {
                    if let Some(tx) = guard.take() {
                        let _ = tx.send(());
                    }
                }
            }
        }
        emit_clone(emit_tab.clone(), ev);
    });

    match res {
        Ok(run_id) => {
            if let Some(id) = event_id {
                crate::runstore::trigger_started(id, &run_id);
            }
            Ok((run_id, done_rx))
        }
        Err(err) => {
            runtime.active_runs.fetch_sub(1, Ordering::SeqCst);
            runtime.failed_runs.fetch_add(1, Ordering::SeqCst);
            Err(err)
        }
    }
}

pub(super) fn dispatch_service_event(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
) -> Result<DispatchResult, String> {
    dispatch_keyed(runtime, graph, backend, engine, emit, None)
}

/// Stores the event, then hands it to the engine according to the service's concurrency policy.
/// The stored copy is what makes the event survive a restart, a full queue or a failing run.
/// A second event with the same idempotency key is reported as a duplicate and not run again.
pub(super) fn dispatch_keyed(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    idempotency_key: Option<&str>,
) -> Result<DispatchResult, String> {
    if runtime.stop_flag.load(Ordering::SeqCst) {
        return Err("Trigger service is stopping".into());
    }
    let stored = serde_json::to_string(&graph).ok().and_then(|json| {
        crate::runstore::trigger_enqueue(
            &runtime.id,
            &runtime.trigger_type,
            idempotency_key,
            &json,
            runtime.max_attempts,
        )
    });
    let event_id = match stored {
        Some(Ok(event)) if event.duplicate => return Ok(DispatchResult::Duplicate(event.id)),
        Some(Ok(event)) => Some(event.id),
        Some(Err(err)) => {
            eprintln!(
                "[trigger:{}] event not stored, running it without a durable copy: {err}",
                runtime.id
            );
            None
        }
        None => None,
    };
    match dispatch_event(runtime, graph, backend, engine, emit, event_id.as_deref()) {
        Ok(DispatchResult::Skipped) => {
            if let Some(id) = &event_id {
                crate::runstore::trigger_skipped(
                    id,
                    "The service was busy and its policy drops events while it runs.",
                );
            }
            Ok(DispatchResult::Skipped)
        }
        Ok(other) => Ok(other),
        // The event is safe in the queue: report it as accepted and let the dispatcher retry.
        Err(err) => match event_id {
            Some(id) => {
                crate::runstore::trigger_requeue(&id, 5_000, &err);
                Ok(DispatchResult::Queued)
            }
            None => Err(err),
        },
    }
}

/// Dispatches the events that are waiting in the store for this service: retries of failed runs
/// and events left over from a previous process.
pub(super) async fn run_event_dispatcher(
    runtime: Arc<ServiceRuntime>,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
        if runtime.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let due =
            crate::runstore::with_current(|store| store.claim_due_trigger_events(&runtime.id, 8))
                .and_then(Result::ok)
                .unwrap_or_default();
        for event in due {
            let graph: WorkflowGraph = match serde_json::from_str(&event.graph_json) {
                Ok(graph) => graph,
                Err(err) => {
                    crate::runstore::with_current(|store| {
                        store.trigger_event_dead(
                            &event.id,
                            &format!("The stored event cannot be read: {err}"),
                        )
                    });
                    continue;
                }
            };
            match dispatch_event(
                &runtime,
                graph,
                backend.clone(),
                &engine,
                &emit,
                Some(&event.id),
            ) {
                Ok(DispatchResult::Skipped) => {
                    crate::runstore::trigger_requeue(&event.id, 2_000, "The service is busy.")
                }
                Ok(_) => {}
                Err(err) => crate::runstore::trigger_requeue(&event.id, 5_000, &err),
            }
        }
    }
}

pub(super) fn dispatch_event(
    runtime: &Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
    event_id: Option<&str>,
) -> Result<DispatchResult, String> {
    if runtime.stop_flag.load(Ordering::SeqCst) {
        return Err("Trigger service is stopping".into());
    }
    match runtime.concurrency {
        ConcurrencyPolicy::Skip => {
            if runtime.active_runs.load(Ordering::SeqCst) > 0 {
                return Ok(DispatchResult::Skipped);
            }
            let (run_id, _done_rx) =
                start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
            Ok(DispatchResult::Started(run_id))
        }
        ConcurrencyPolicy::Queue => {
            let tx = runtime
                .queue_tx
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .ok_or_else(|| "Service queue closed".to_string())?;
            tx.try_send((graph, event_id.map(str::to_string)))
                .map_err(|_| "Service queue full (64 pending runs)".to_string())?;
            Ok(DispatchResult::Queued)
        }
        ConcurrencyPolicy::Parallel => {
            let Some(sem) = runtime.parallel_sem.clone() else {
                let (run_id, _done_rx) =
                    start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
                return Ok(DispatchResult::Started(run_id));
            };
            let Ok(permit) = sem.try_acquire_owned() else {
                return Ok(DispatchResult::Skipped);
            };
            let (run_id, done_rx) =
                start_run_tracked(runtime, graph, backend, engine, emit, event_id)?;
            spawn_async(async move {
                let _permit = permit;
                let _ = done_rx.await;
            });
            Ok(DispatchResult::Started(run_id))
        }
    }
}

impl TriggerManager {
    pub fn status(&self) -> TriggerStatus {
        let mut services = Vec::new();
        let mut webhook_running = false;
        let mut webhook_port = 14290u16;
        let mut interval_running = false;
        let mut interval_minutes = 30u64;
        let mut telegram_running = false;

        if let Ok(guard) = self.services.lock() {
            for svc in guard.values() {
                let snap = svc.snapshot();
                if snap.running {
                    match svc.trigger_type.as_str() {
                        "webhook" => {
                            webhook_running = true;
                            if let Some(p) = svc.webhook_port {
                                webhook_port = p;
                            }
                        }
                        "interval" => {
                            interval_running = true;
                            if let Some(m) = svc.interval_minutes {
                                interval_minutes = m;
                            }
                        }
                        "telegram" => {
                            telegram_running = true;
                        }
                        _ => {}
                    }
                }
                services.push(snap);
            }
        }
        services.sort_by(|a, b| a.id.cmp(&b.id));

        TriggerStatus {
            webhook_running,
            webhook_port,
            interval_running,
            interval_minutes,
            telegram_running,
            services,
        }
    }

    pub fn active_run_count(&self) -> usize {
        self.services
            .lock()
            .map(|g| {
                g.values()
                    .map(|s| s.active_runs.load(Ordering::SeqCst))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Hands an HTTP request to a webhook-style service (`POST /webhooks/<id>` on `serve`).
    /// `None` when no running service has an HTTP endpoint under that id.
    pub async fn handle_http(
        &self,
        service_id: &str,
        req: &crate::gateway::ParsedRequest,
    ) -> Option<crate::gateway::Reply> {
        let endpoint = {
            let guard = self.services.lock().ok()?;
            let runtime = guard.get(service_id)?;
            let slot = runtime.endpoint.lock().ok()?;
            slot.clone()?
        };
        // Both services accept their classic path; the router always uses the first.
        let path = if self.trigger_type_of(service_id).as_deref() == Some("email_webhook") {
            "/email"
        } else {
            "/trigger"
        };
        let (status, body) = endpoint(TriggerHttpRequest::from_parsed(req, path)).await;
        Some(crate::gateway::Reply::json(status, &body))
    }

    pub(super) fn trigger_type_of(&self, service_id: &str) -> Option<String> {
        self.services
            .lock()
            .ok()?
            .get(service_id)
            .map(|s| s.trigger_type.clone())
    }

    pub fn stop_service(&self, service_id: &str) -> bool {
        if let Ok(mut guard) = self.services.lock() {
            if let Some(svc) = guard.remove(service_id) {
                svc.stop();
                return true;
            }
        }
        false
    }

    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.services.lock() {
            for (_, svc) in guard.drain() {
                svc.stop();
            }
        }
    }

    pub async fn wait_for_active_runs(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        while self.active_run_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    pub fn stop_webhook(&self) {
        self.stop_service(DESKTOP_WEBHOOK_ID);
    }

    pub fn stop_interval(&self) {
        self.stop_service(DESKTOP_INTERVAL_ID);
    }

    pub fn stop_cron(&self) {
        self.stop_service(DESKTOP_CRON_ID);
    }

    pub fn stop_telegram(&self) {
        self.stop_service(DESKTOP_TELEGRAM_ID);
    }

    pub fn stop_email(&self) {
        self.stop_service(DESKTOP_EMAIL_ID);
    }
}
