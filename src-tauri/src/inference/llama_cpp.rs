//! The local model server: `LlamaCppManager` owns the `llama-server` process.
//!
//! See "Local models" in `docs/architecture.md`.

mod load_plan;
mod local_api;
mod metrics;
mod model_identity;
mod probe;
mod progress;
mod request_options;
mod streaming;
mod validation;
use self::load_plan::*;
use self::local_api::*;
pub use self::metrics::*;
use self::model_identity::*;
use self::probe::*;
pub use self::progress::*;
use self::request_options::*;
use self::streaming::*;
pub(crate) use self::validation::*;

mod chat;
mod runtime_load;
mod runtime_monitor;

use crate::inference::{
    ChatRequest, ChatResponse, ModelError, ModelLoadConfig, PromptProgress, ToolCall,
    ToolCallFunction,
};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::{
    Mutex, OwnedMutexGuard, OwnedRwLockWriteGuard, OwnedSemaphorePermit, RwLock, RwLockReadGuard,
    RwLockWriteGuard, Semaphore,
};

struct ActiveRuntime {
    identity: Arc<()>,
    model_id: String,
    api_key: Option<String>,
    config: ModelLoadConfig,
    // Preserve the requested configuration for lease matching after a
    // transient memory retry. The actual config is still used for rollback.
    retry_original: Option<ModelLoadConfig>,
    moe_offload: MoeOffload,
    moe_requested_cpu_layers: Option<u64>,
    moe_requested_expert_weight_bytes: Option<u64>,
    mtp_enabled: bool,
    slots: Option<u32>,
    shared_context: Option<Arc<Semaphore>>,
    port: u16,
    child: Child,
    // Keep shared file locks for the lifetime of the child runtime.
    _model_file_locks: Vec<std::fs::File>,
    prompt_counts: PromptCountCache,
    memory_history: RuntimeMemoryHistory,
}

pub struct RuntimeLease<'a> {
    pub port: u16,
    _guard: RwLockReadGuard<'a, ()>,
    /// Lists the model as in use (by this lease's owner) while the lease lives.
    _use: crate::inference::model_uses::UseGuard,
}

/// While it lives no model is loaded, so the files of a runtime can be replaced.
pub(crate) struct RuntimeHold {
    _admission: OwnedMutexGuard<()>,
    _exclusive: Option<OwnedRwLockWriteGuard<()>>,
    /// The model that was running on those files, stopped for the change.
    pub(crate) stopped: Option<ModelLoadConfig>,
}

#[derive(Clone, Default)]
pub struct LlamaCppManager {
    admission: Arc<Mutex<()>>,
    leases: Arc<RwLock<()>>,
    active: Arc<Mutex<Option<ActiveRuntime>>>,
}

impl LlamaCppManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Force a fresh runtime under the same admission and lease locks as
    /// normal loading; preflight happens before the old runtime is stopped.
    pub async fn reload(&self, config: ModelLoadConfig) -> Result<u16, ModelError> {
        let _admission = self.admission.lock().await;
        let _exclusive = self.leases.write().await;
        // Shared like every other load, so the chat and harnesses can use it at once.
        self.replace_runtime(config, Some(0), None).await
    }

    /// Return the most recent periodic measurement, without starting another
    /// OS probe for every UI or headless client.
    pub(crate) async fn runtime_memory_sample(&self) -> Option<RuntimeMemorySample> {
        let mut active = self.active.try_lock().ok()?;
        let runtime = active.as_mut()?;
        if !matches!(runtime.child.try_wait(), Ok(None)) {
            return None;
        }
        let (measured_at, sample) = runtime.memory_history.latest.as_ref()?;
        if measured_at.elapsed() > MEMORY_SAMPLE_MAX_AGE {
            return None;
        }
        // Inference counters are updated on completion, independently of OS probes.
        let mut sample = sample.clone();
        sample.last_speculative = runtime.memory_history.last_speculative.clone();
        sample.speculative_totals = runtime.memory_history.speculative_totals.clone();
        sample.mtp_observations = runtime.memory_history.mtp_observations.clone();
        sample.generation_totals = runtime.memory_history.generation_totals.clone();
        sample.prefill_totals = runtime.memory_history.prefill_totals.clone();
        Some(sample)
    }

    /// The configuration of the model that is running now, if its process is alive.
    pub(crate) async fn active_config(&self) -> Option<ModelLoadConfig> {
        self.active.lock().await.as_mut().and_then(|current| {
            matches!(current.child.try_wait(), Ok(None)).then(|| current.config.clone())
        })
    }

    pub(crate) async fn active_model(&self) -> Option<(String, u32)> {
        self.active.lock().await.as_mut().and_then(|current| {
            matches!(current.child.try_wait(), Ok(None)).then(|| {
                (
                    short_model_name(&current.config.model_path),
                    current.config.context_size,
                )
            })
        })
    }

    pub async fn ensure_loaded(&self, config: ModelLoadConfig) -> Result<u16, ModelError> {
        self.ensure_loaded_cancellable(config, None).await
    }

    pub async fn ensure_loaded_cancellable(
        &self,
        config: ModelLoadConfig,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<u16, ModelError> {
        Ok(self.lease(config, None, cancel).await?.port)
    }

    /// Hold a runtime lease for the full lifetime of a non-agent request or
    /// workflow node. A bare port from ensure_loaded is not a lifetime guard.
    pub(crate) async fn lease_for_request(
        &self,
        config: ModelLoadConfig,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<RuntimeLease<'_>, ModelError> {
        self.lease(config, None, cancel).await
    }

    /// How many requests the runtime on `port` decodes at once: its slots, or two when
    /// they share one context window (admission then keeps them within it).
    pub(crate) async fn concurrent_requests(&self, port: u16) -> u32 {
        self.active
            .lock()
            .await
            .as_ref()
            .filter(|runtime| runtime.port == port)
            .map_or(1, |runtime| {
                match (runtime.slots, &runtime.shared_context) {
                    (_, Some(_)) => 2,
                    (Some(n), None) => n.max(1),
                    (None, None) => 1,
                }
            })
    }

    pub async fn lease_for_agent(
        &self,
        config: ModelLoadConfig,
        parallelism: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RuntimeLease<'_>, ModelError> {
        self.lease(config, Some(parallelism), Some(cancel)).await
    }

    async fn lease(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<RuntimeLease<'_>, ModelError> {
        // Listed as waiting until the runtime serves this model.
        let in_use = crate::inference::model_uses::begin(
            &validation::short_model_name(&config.model_path),
            false,
            cancel,
        );
        // Cancellation is safe while waiting for locks, but must not drop the
        // load future once it starts changing the child process.
        let _admission = wait_or_cancel(self.admission.lock(), cancel).await?;
        let shared = wait_or_cancel(self.leases.read(), cancel).await?;
        let compatible_port = self.active.lock().await.as_mut().and_then(|current| {
            ((current.config == config || current.retry_original.as_ref() == Some(&config))
                && slots_compatible(current.slots, current.shared_context.is_some(), slots)
                && matches!(current.child.try_wait(), Ok(None)))
            .then_some(current.port)
        });
        check_load_cancel(cancel)?;
        if let Some(port) = compatible_port {
            in_use.started();
            return Ok(RuntimeLease {
                port,
                _guard: shared,
                _use: in_use,
            });
        }
        drop(shared);
        let exclusive = wait_or_cancel(self.leases.write(), cancel).await?;
        // A plain request (a workflow node) loads the model the way the agent chat does, with
        // automatic slots and a shared context: whoever loads it first, the chat and the
        // harnesses on the same model then share one runtime instead of reloading it in turn.
        let port = self
            .replace_runtime(config, slots.or(Some(0)), cancel)
            .await?;
        in_use.started();
        Ok(RuntimeLease {
            port,
            _guard: RwLockWriteGuard::downgrade(exclusive),
            _use: in_use,
        })
    }

    pub async fn shutdown(&self) {
        let _exclusive = self.leases.write().await;
        let _ = self.stop_active().await;
    }

    /// Holds back new loads and, once its requests end, stops the model if it runs on the files
    /// about to change. A model on other files goes on.
    pub(crate) async fn hold_for_file_change(
        &self,
        uses_files: impl Fn(&ModelLoadConfig) -> bool,
    ) -> Result<RuntimeHold, String> {
        let admission = self.admission.clone().lock_owned().await;
        let stopped = self.active_config().await.filter(uses_files);
        let exclusive = match stopped {
            Some(_) => {
                let exclusive = self.leases.clone().write_owned().await;
                self.stop_active().await?;
                Some(exclusive)
            }
            None => None,
        };
        Ok(RuntimeHold {
            _admission: admission,
            _exclusive: exclusive,
            stopped,
        })
    }

    /// The caller holds the exclusive lease.
    async fn stop_active(&self) -> Result<(), String> {
        let mut guard = self.active.lock().await;
        if let Some(ref mut current) = *guard {
            let prev_name = short_model_name(&current.config.model_path);
            emit_load_progress(
                "unloading",
                &prev_name,
                Some(50),
                format!("Unloading {prev_name} from VRAM…"),
            );
            if let Err(error) = current.child.kill().await {
                if !matches!(current.child.try_wait(), Ok(Some(_))) {
                    emit_load_progress(
                        "error",
                        &prev_name,
                        None,
                        format!("Could not stop runtime: {error}"),
                    );
                    return Err(format!("Could not stop runtime: {error}"));
                }
            }
            if let Err(error) = current.child.wait().await {
                emit_load_progress(
                    "error",
                    &prev_name,
                    None,
                    format!("Could not reap runtime: {error}"),
                );
                return Err(format!("Could not reap runtime: {error}"));
            }
            emit_load_progress("unloaded", &prev_name, None, "Runtime stopped");
        }
        *guard = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
