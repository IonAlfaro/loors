//! Watches the running server: its memory and whether it is still there.

use super::load_plan::MoeOffload;
use super::local_api::{authenticate_local, local_client};
use super::metrics::{sample_process_memory, RuntimeMemorySample, MEMORY_SAMPLE_INTERVAL};
use super::progress::emit_load_progress;
use super::streaming::IdleRuntimeWatchdog;
use super::validation::short_model_name;
use super::LlamaCppManager;
use std::sync::Arc;
use std::time::Duration;

impl LlamaCppManager {
    // Sampling is independent of the idle watchdog and UI polling. It can
    // observe busy runtimes without acquiring admission or inference leases.
    pub(super) fn monitor_memory(&self, identity: Arc<()>) {
        let weak = Arc::downgrade(&self.active);
        tokio::spawn(async move {
            loop {
                let Some(active) = weak.upgrade() else {
                    break;
                };
                let pid = {
                    let mut guard = active.lock().await;
                    let Some(runtime) = guard.as_mut() else {
                        break;
                    };
                    if !Arc::ptr_eq(&runtime.identity, &identity)
                        || !matches!(runtime.child.try_wait(), Ok(None))
                    {
                        break;
                    }
                    let Some(pid) = runtime.child.id() else {
                        break;
                    };
                    pid
                };
                drop(active);
                let measured = tokio::task::spawn_blocking(move || {
                    let memory = sample_process_memory(pid)?;
                    Some((
                        memory,
                        crate::hardware::macos_process_footprint(pid),
                        crate::hardware::amd_process_memory(pid),
                        crate::hardware::nvidia_process_memory(pid),
                        crate::hardware::windows_gpu_process_memory(pid),
                    ))
                })
                .await
                .ok()
                .flatten();
                let Some(active) = weak.upgrade() else {
                    break;
                };
                {
                    let mut guard = active.lock().await;
                    let Some(runtime) = guard.as_mut() else {
                        break;
                    };
                    if !Arc::ptr_eq(&runtime.identity, &identity)
                        || runtime.child.id() != Some(pid)
                        || !matches!(runtime.child.try_wait(), Ok(None))
                    {
                        break;
                    }
                    if let Some((
                        (resident_bytes, virtual_bytes),
                        macos_physical_footprint_bytes,
                        amd_gpu_memory,
                        nvidia_gpu_memory,
                        windows_gpu_memory,
                    )) = measured
                    {
                        runtime.memory_history.peaks.observe(
                            resident_bytes,
                            virtual_bytes,
                            macos_physical_footprint_bytes,
                            amd_gpu_memory.as_ref(),
                            &nvidia_gpu_memory,
                            &windows_gpu_memory,
                        );
                        runtime.memory_history.latest = Some((
                            tokio::time::Instant::now(),
                            RuntimeMemorySample {
                                model_path: runtime.config.model_path.clone(),
                                pid,
                                resident_bytes,
                                virtual_bytes,
                                macos_physical_footprint_bytes,
                                amd_gpu_memory,
                                nvidia_gpu_memory,
                                windows_gpu_memory,
                                context_size: runtime.config.context_size,
                                buffers: runtime.buffers,
                                effective_ubatch_size: runtime.config.ubatch_size,
                                memory_retry_used: runtime.retry_original.is_some()
                                    || runtime.moe_offload != MoeOffload::None,
                                mtp_enabled: runtime.mtp_enabled,
                                moe_offload_mode: runtime.moe_offload.label(),
                                moe_requested_cpu_layers: runtime.moe_requested_cpu_layers,
                                moe_requested_expert_weight_bytes: runtime
                                    .moe_requested_expert_weight_bytes,
                                last_speculative: runtime.memory_history.last_speculative.clone(),
                                speculative_totals: runtime
                                    .memory_history
                                    .speculative_totals
                                    .clone(),
                                mtp_observations: runtime.memory_history.mtp_observations.clone(),
                                generation_totals: runtime.memory_history.generation_totals.clone(),
                                prefill_totals: runtime.memory_history.prefill_totals.clone(),
                                peaks: runtime.memory_history.peaks.clone(),
                            },
                        ));
                    } else {
                        runtime.memory_history.latest = None;
                    }
                }
                drop(active);
                // One probe at a time; no catch-up burst if a driver is slow.
                tokio::time::sleep(MEMORY_SAMPLE_INTERVAL).await;
            }
        });
    }

    // The watcher owns no strong reference to the manager or model locks.
    // Its identity check prevents an old child from clearing a newer runtime.
    pub(super) fn monitor_runtime(&self, identity: Arc<()>) {
        let active = Arc::downgrade(&self.active);
        let leases = Arc::downgrade(&self.leases);
        let admission = Arc::downgrade(&self.admission);
        tokio::spawn(async move {
            let mut watchdog = IdleRuntimeWatchdog::new();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(active) = active.upgrade() else {
                    break;
                };
                let mut guard = active.lock().await;
                let Some(runtime) = guard.as_mut() else {
                    break;
                };
                if !Arc::ptr_eq(&runtime.identity, &identity) {
                    break;
                }
                if let Ok(Some(status)) = runtime.child.try_wait() {
                    let name = short_model_name(&runtime.config.model_path);
                    *guard = None;
                    emit_load_progress(
                        "crashed",
                        &name,
                        None,
                        format!("llama-server exited unexpectedly: {status}"),
                    );
                    break;
                }
                let port = runtime.port;
                let api_key = runtime.api_key.clone();
                drop(guard);

                let Some(leases) = leases.upgrade() else {
                    break;
                };
                let Some(admission) = admission.upgrade() else {
                    break;
                };
                // Preserve the normal lock order. Never interrupt a generation
                // or delay an already queued model switch to run a health probe.
                let Ok(_admission) = admission.try_lock() else {
                    watchdog.busy();
                    continue;
                };
                let Ok(_idle) = leases.try_write() else {
                    watchdog.busy();
                    continue;
                };
                if !watchdog.probe_due() {
                    continue;
                }
                let Ok(client) = local_client() else {
                    continue;
                };
                // Any HTTP response proves the listener is responsive; a 503
                // may indicate server work continuing after request cancellation.
                let responsive = authenticate_local(
                    client.get(format!("http://127.0.0.1:{port}/health")),
                    api_key.as_deref(),
                )
                .timeout(Duration::from_secs(2))
                .send()
                .await
                .is_ok();
                if !watchdog.record_probe(responsive) {
                    continue;
                }

                let mut guard = active.lock().await;
                let Some(runtime) = guard.as_mut() else {
                    break;
                };
                if !Arc::ptr_eq(&runtime.identity, &identity) {
                    break;
                }
                let name = short_model_name(&runtime.config.model_path);
                // Still holding the idle lease; no new request can enter
                // between the failed probe and the termination.
                if runtime.child.kill().await.is_err()
                    && !matches!(runtime.child.try_wait(), Ok(Some(_)))
                {
                    watchdog.busy();
                    continue;
                }
                *guard = None;
                emit_load_progress("crashed", &name, None,
                    "llama-server did not respond to three idle health probes; the model will load again on the next request.");
                break;
            }
        });
    }
}
