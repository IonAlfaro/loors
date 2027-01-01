//! The load itself and its recovery steps when graphics memory runs out.

use super::server_launch::{
    announce_storage_pressure, build_server_command, estimate_storage_pressure,
    expert_weight_bytes, spawn_stderr_reader, stop_active_runtime, ServerLaunch, StartupWatch,
};
use crate::inference::llama_cpp::load_plan::{
    compatible_moe_recovery_modes, gpu_args_for_placement, memory_retry_config, moe_offload_args,
    profile_fit_margin_mb, shared_gpu_fit_margin_mb, with_fit_margin, LoadAttempt, LoadOutcome,
    MoeOffload,
};
use crate::inference::llama_cpp::local_api::{local_api_key_file, local_client};
use crate::inference::llama_cpp::metrics::RuntimeMemoryHistory;
use crate::inference::llama_cpp::model_identity::PromptCountCache;
use crate::inference::llama_cpp::probe::{
    check_load_cancel, pick_free_port, runtime_capabilities, wait_or_cancel,
};
use crate::inference::llama_cpp::progress::{
    emit_load_progress, LoadProgressGate, StartupDiagnostics,
};
use crate::inference::llama_cpp::validation::{
    short_model_name, validate_model_files, validated_extra_args,
};
use crate::inference::llama_cpp::{ActiveRuntime, LlamaCppManager};
use crate::inference::{ModelError, ModelLoadConfig};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// What the expert-offload recovery needs from the load that just failed.
pub(super) struct ExpertRecovery<'a> {
    pub(super) config: &'a ModelLoadConfig,
    pub(super) retry_config: &'a ModelLoadConfig,
    pub(super) slots: Option<u32>,
    pub(super) cancel: Option<&'a Arc<AtomicBool>>,
    pub(super) suggested_experts: Option<u64>,
    pub(super) preventive_moe: Option<MoeOffload>,
}

/// Another way to load the same model.
pub(super) struct Retry<'a> {
    pub(super) config: ModelLoadConfig,
    pub(super) attempt: LoadAttempt<'a>,
    /// What the error says before the reason when this one fails too.
    pub(super) failure: &'a str,
}

impl LlamaCppManager {
    // The caller must hold admission and the exclusive lease. Both explicit
    // reloads and agent-driven switches use this transaction. Never return the
    // restored server as if it were the requested model.
    pub(in super::super) async fn replace_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<u16, ModelError> {
        check_load_cancel(cancel)?;
        let previous = self.active.lock().await.as_mut().and_then(|current| {
            matches!(current.child.try_wait(), Ok(None)).then(|| {
                (
                    current.config.clone(),
                    current.slots,
                    current.retry_original.clone(),
                    current.moe_offload,
                    current.mtp_enabled,
                )
            })
        });
        let result = self
            .replace_runtime_inner(config, slots, cancel, previous.is_none())
            .await;
        let Err(error) = result else {
            return result;
        };
        if self.active_model().await.is_some() {
            return Err(error);
        }
        let Some((config, slots, original, moe, mtp)) = previous else {
            return Err(error);
        };

        // Restore only once. An independent, bounded cancellation flag keeps
        // rollback from inheriting the cancelled replacement request.
        let cancelled = error == ModelError::Cancelled || check_load_cancel(cancel).is_err();
        let name = short_model_name(&config.model_path);
        emit_load_progress("starting", &name, Some(5), "Restoring previous model");
        let rollback_cancel = Arc::new(AtomicBool::new(false));
        let flag = rollback_cancel.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            flag.store(true, Ordering::SeqCst);
        });
        let mut outcome = LoadOutcome::default();
        let restored = self
            .load_runtime(
                config,
                slots,
                Some(&rollback_cancel),
                LoadAttempt::new(mtp, moe),
                &mut outcome,
            )
            .await;
        timer.abort();
        match restored {
            Ok(_) => {
                if let Some(runtime) = self.active.lock().await.as_mut() {
                    runtime.retry_original = original;
                }
                if cancelled || check_load_cancel(cancel).is_err() {
                    Err(ModelError::Cancelled)
                } else {
                    Err(error.explained("Previous model restored."))
                }
            }
            Err(restore_error) => {
                emit_load_progress(
                    "error",
                    &name,
                    None,
                    format!("Could not restore previous model: {restore_error}"),
                );
                if cancelled || check_load_cancel(cancel).is_err() {
                    Err(ModelError::Cancelled)
                } else {
                    Err(error
                        .explained(format!("Could not restore previous model: {restore_error}")))
                }
            }
        }
    }

    pub(in super::super) async fn replace_runtime_inner(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        cold_load: bool,
    ) -> Result<u16, ModelError> {
        check_load_cancel(cancel)?;
        let mut outcome = LoadOutcome::default();
        let mut suggested_experts = None;
        let mut preventive_moe = None;
        let preventive = cold_load.then_some((&mut suggested_experts, &mut preventive_moe));
        let mut error = match self
            .load_runtime(
                config.clone(),
                slots,
                cancel,
                LoadAttempt {
                    preventive,
                    ..LoadAttempt::new(true, MoeOffload::None)
                },
                &mut outcome,
            )
            .await
        {
            Ok(port) => return Ok(port),
            Err(error) => error,
        };
        // A cancellation should not trigger a potentially expensive recovery.
        if error == ModelError::Cancelled || check_load_cancel(cancel).is_err() {
            return Err(ModelError::Cancelled);
        }
        // A failed preflight may have left the original process running.
        if self.active_model().await.is_some() {
            return Err(error);
        }
        if preventive_moe.is_some() {
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                "Preventive expert placement failed. Retrying with normal GPU placement.",
            );
            if let Some(port) = self
                .retry_load(
                    Retry {
                        config: config.clone(),
                        attempt: LoadAttempt::new(true, MoeOffload::None),
                        failure: "Normal placement retry failed",
                    },
                    slots,
                    cancel,
                    &mut outcome,
                    &mut error,
                )
                .await?
            {
                return Ok(port);
            }
        }
        if outcome.mtp_attempted {
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                "MTP startup failed. Retrying without speculative decoding.",
            );
            if let Some(port) = self
                .retry_load(
                    Retry {
                        config: config.clone(),
                        attempt: LoadAttempt::new(false, MoeOffload::None),
                        failure: "Non-MTP retry failed",
                    },
                    slots,
                    cancel,
                    &mut outcome,
                    &mut error,
                )
                .await?
            {
                return Ok(port);
            }
        }
        let mut moe_retry_config = config.clone();
        if let Some(retry) = memory_retry_config(&config, outcome.gpu_oom) {
            moe_retry_config = retry.clone();
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                format!(
                    "GPU memory exhausted. Retrying once with microbatch {} instead of {}.",
                    retry.ubatch_size, config.ubatch_size
                ),
            );
            if let Some(port) = self
                .retry_load(
                    Retry {
                        config: retry,
                        attempt: LoadAttempt::new(false, MoeOffload::None),
                        failure: "Reduced-microbatch retry failed",
                    },
                    slots,
                    cancel,
                    &mut outcome,
                    &mut error,
                )
                .await?
            {
                if let Some(runtime) = self.active.lock().await.as_mut() {
                    runtime.retry_original = Some(config);
                }
                return Ok(port);
            }
        }
        // Bound recovery to one partial and one full expert offload attempt.
        if outcome.gpu_oom && config.gpu_layers == crate::inference::GPU_LAYERS_AUTO {
            let request = ExpertRecovery {
                config: &config,
                retry_config: &moe_retry_config,
                slots,
                cancel,
                suggested_experts,
                preventive_moe,
            };
            if let Some(port) = self.recover_with_cpu_experts(request, &mut error).await? {
                return Ok(port);
            }
        }
        Err(error)
    }

    /// One recovery attempt: `Ok(Some(port))` when it loads, `Ok(None)` after noting why it
    /// failed in `error`, `Err` when the load was cancelled.
    pub(super) async fn retry_load(
        &self,
        retry: Retry<'_>,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        outcome: &mut LoadOutcome,
        error: &mut ModelError,
    ) -> Result<Option<u16>, ModelError> {
        let Retry {
            config,
            attempt,
            failure,
        } = retry;
        match self
            .load_runtime(config, slots, cancel, attempt, outcome)
            .await
        {
            Ok(port) => Ok(Some(port)),
            Err(retry_error) => {
                if retry_error == ModelError::Cancelled || check_load_cancel(cancel).is_err() {
                    return Err(ModelError::Cancelled);
                }
                *error = error.clone().explained(format!("{failure}: {retry_error}"));
                Ok(None)
            }
        }
    }

    /// Retries the load with the routed experts moved to CPU, as far as the host's memory allows.
    pub(super) async fn recover_with_cpu_experts(
        &self,
        request: ExpertRecovery<'_>,
        error: &mut ModelError,
    ) -> Result<Option<u16>, ModelError> {
        let ExpertRecovery {
            config,
            retry_config: moe_retry_config,
            slots,
            cancel,
            suggested_experts,
            preventive_moe,
        } = request;
        // Keep the model stable across budget calculation and all recovery attempts.
        match crate::models::lock_model_use(Path::new(&config.model_path), false) {
            Ok(_recovery_model_lock) => {
                let metadata_path = std::path::PathBuf::from(&config.model_path);
                let eligible = wait_or_cancel(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            crate::inference::gguf_metadata::expert_shard_paths(&metadata_path)
                                .and_then(|paths| {
                                    crate::inference::gguf_metadata::read_metadata(paths.first()?)
                                })
                                .and_then(|m| m.expert_count.zip(m.expert_used_count))
                                .is_some_and(|(total, used)| used > 0 && used <= total)
                        })
                        .await
                        .unwrap_or(false)
                    },
                    cancel,
                )
                .await?;
                if eligible {
                    let hardware = wait_or_cancel(
                        async {
                            tokio::task::spawn_blocking(crate::hardware::detect_hardware_profile)
                                .await
                                .ok()
                        },
                        cancel,
                    )
                    .await?;
                    // Shared-memory systems cannot gain physical capacity merely by
                    // moving weights to CPU. Prefer a smaller placement change.
                    let shared = hardware
                        .as_ref()
                        .is_none_or(|h| h.shared_memory_likely || h.gpus.len() != 1);
                    let available_ram = hardware.as_ref().and_then(|h| h.available_ram_mb);
                    let path = std::path::PathBuf::from(&config.model_path);
                    let expert_storage = wait_or_cancel(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                crate::inference::gguf_metadata::aggregate_expert_storage(&path)
                            })
                            .await
                            .ok()
                            .flatten()
                        },
                        cancel,
                    )
                    .await?;
                    let budgeted = available_ram.and_then(|ram| {
                        crate::inference::gguf_metadata::routed_layers_within_host_budget(
                            expert_storage.as_ref()?,
                            ram,
                            shared,
                        )
                    });
                    let caps =
                        wait_or_cancel(runtime_capabilities(&config.binary_path), cancel).await?;
                    let total_layers = expert_storage
                        .as_ref()
                        .and_then(|layers| u64::try_from(layers.len()).ok());
                    let modes = compatible_moe_recovery_modes(
                        &caps,
                        shared,
                        available_ram,
                        budgeted,
                        total_layers,
                        suggested_experts,
                    );
                    if !modes.is_empty() {
                        emit_load_progress(
                            "starting",
                            &short_model_name(&config.model_path),
                            Some(10),
                            "GPU memory exhausted. Retrying with CPU expert offload.",
                        );
                    }
                    for mode in modes {
                        if config == moe_retry_config && preventive_moe == Some(mode) {
                            continue;
                        }
                        check_load_cancel(cancel)?;
                        let mut recovery_outcome = LoadOutcome::default();
                        match self
                            .load_runtime(
                                moe_retry_config.clone(),
                                slots,
                                cancel,
                                LoadAttempt {
                                    recovery_storage: Some(&expert_storage),
                                    ..LoadAttempt::new(false, mode)
                                },
                                &mut recovery_outcome,
                            )
                            .await
                        {
                            Ok(port) => {
                                if let Some(runtime) = self.active.lock().await.as_mut() {
                                    runtime.retry_original = Some(config.clone());
                                }
                                return Ok(Some(port));
                            }
                            Err(retry_error) => {
                                if retry_error == ModelError::Cancelled
                                    || check_load_cancel(cancel).is_err()
                                {
                                    return Err(ModelError::Cancelled);
                                }
                                *error = error
                                    .clone()
                                    .explained(format!("CPU expert offload retry: {retry_error}"));
                                // Only escalate placement after another GPU OOM, or when
                                // the current mode is unsupported (full-only runtimes).
                                if !recovery_outcome.gpu_oom && !recovery_outcome.moe_unsupported {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Err(lock_error) => {
                *error = error
                    .clone()
                    .explained(format!("CPU expert offload preflight: {lock_error}"));
            }
        }
        Ok(None)
    }

    pub(in super::super) async fn load_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        attempt: LoadAttempt<'_>,
        outcome: &mut LoadOutcome,
    ) -> Result<u16, ModelError> {
        let LoadAttempt {
            allow_mtp,
            moe: mut cpu_moe_retry,
            recovery_storage,
            preventive: preventive_config,
        } = attempt;
        *outcome = LoadOutcome::default();
        check_load_cancel(cancel)?;
        let client = local_client()?;
        let extra_args = validated_extra_args(&config.extra_args)?;
        // Acquire shared file locks before checking paths and keep them while
        // llama.cpp has the model mapped. Deletion/replacement uses exclusive locks.
        let mut model_file_locks = vec![crate::models::lock_model_use(
            Path::new(&config.model_path),
            false,
        )?];
        if let Some(projector) = config.mmproj_path.as_deref() {
            model_file_locks.push(crate::models::lock_model_use(Path::new(projector), false)?);
        }
        // Validate before stopping a currently working model.
        let model_file = validate_model_files(&config.model_path, config.mmproj_path.as_deref())?;
        // Reserve a candidate port before disrupting the current runtime.
        let port = pick_free_port()?;

        // Capability discovery is read-only and can be cancelled before the old
        // runtime is disturbed.
        let capabilities =
            wait_or_cancel(runtime_capabilities(&config.binary_path), cancel).await?;
        // Never put secrets in command-line arguments. The private key file
        // lives only through startup; llama-server reads its contents at launch.
        let (api_key, api_key_file) = if capabilities.api_key_file {
            let (key, file) = local_api_key_file()?;
            (Some(key), Some(file))
        } else {
            (None, None)
        };
        // Native fitting remains responsible for placement. Initial cold-load
        // estimates may suggest expert placement but never change compute buffers.
        if allow_mtp
            && config.gpu_layers == crate::inference::GPU_LAYERS_AUTO
            && cpu_moe_retry == MoeOffload::None
        {
            let can_suggest_experts = preventive_config.is_some()
                && capabilities.n_cpu_moe
                && config.mmproj_path.is_none();
            let pressure = estimate_storage_pressure(
                &config,
                &model_file,
                slots,
                &capabilities,
                can_suggest_experts,
                cancel,
            )
            .await?;
            if let Some((true, suggested)) = pressure {
                announce_storage_pressure(
                    &config,
                    &capabilities,
                    suggested,
                    preventive_config,
                    &mut cpu_moe_retry,
                );
            }
        }
        let shared_context = slots == Some(0) && capabilities.unified_context;
        let gpu_args = gpu_args_for_placement(config.gpu_layers, &capabilities, cpu_moe_retry)?;
        let margin = tokio::task::spawn_blocking(|| {
            shared_gpu_fit_margin_mb(&crate::hardware::detect_hardware_profile())
        })
        .await
        .ok()
        .flatten();
        let margin = profile_fit_margin_mb(margin, config.gpu_margin_mb);
        let gpu_args = with_fit_margin(gpu_args, &capabilities, margin);
        let moe_args = if cpu_moe_retry == MoeOffload::None {
            Vec::new()
        } else {
            let metadata = crate::inference::gguf_metadata::read_metadata(Path::new(&model_file))
                .ok_or("MoE metadata unavailable")?;
            moe_offload_args(cpu_moe_retry, &capabilities, &metadata).ok_or_else(|| {
                outcome.moe_unsupported = true;
                "Requested CPU expert offload unavailable for this model or runtime"
            })?
        };
        let moe_requested_cpu_layers = if cpu_moe_retry == MoeOffload::None {
            Some(0)
        } else {
            moe_args
                .windows(2)
                .find(|pair| pair[0] == "--n-cpu-moe")
                .and_then(|pair| pair[1].parse::<u64>().ok())
        };
        let moe_requested_expert_weight_bytes = if cpu_moe_retry == MoeOffload::None {
            Some(0)
        } else if let Some(storage) = recovery_storage {
            storage.as_ref().and_then(|layers| {
                let count = if cpu_moe_retry == MoeOffload::Full {
                    layers.len() as u64
                } else {
                    moe_requested_cpu_layers?
                };
                crate::inference::gguf_metadata::routed_prefix_storage_bytes(layers, count)
            })
        } else {
            expert_weight_bytes(&model_file, cpu_moe_retry, moe_requested_cpu_layers, cancel)
                .await?
        };
        let mut guard = self.active.lock().await;
        check_load_cancel(cancel)?;
        let target_name = short_model_name(&config.model_path);

        if let Some(ref mut current) = *guard {
            stop_active_runtime(current).await?;
            *guard = None;
        }

        if check_load_cancel(cancel).is_err() {
            emit_load_progress("cancelled", &target_name, None, "Model loading cancelled");
            return Err(ModelError::Cancelled);
        }
        emit_load_progress(
            "starting",
            &target_name,
            Some(10),
            format!("Starting llama-server for {target_name}…"),
        );

        let (mut cmd, mut model_id) = build_server_command(
            ServerLaunch {
                config: &config,
                model_file: &model_file,
                port,
                slots,
                capabilities: &capabilities,
                api_key_file: api_key_file.as_ref(),
                gpu_args,
                moe_args: &moe_args,
                cpu_moe_retry,
                allow_mtp,
                extra_args,
                shared_context,
                target_name: &target_name,
            },
            outcome,
        )?;
        crate::process_guard::die_with_app(&mut cmd);

        let mut child = cmd.spawn().map_err(|e| {
            emit_load_progress("error", &target_name, None, "Could not start llama-server");
            format!("Could not start llama-server ({}): {e}", config.binary_path)
        })?;
        crate::process_guard::bind_to_app_lifetime(&child);

        let progress_gate = LoadProgressGate::new();
        let stderr_tail = Arc::new(std::sync::Mutex::new(StartupDiagnostics::default()));
        let mut stderr_reader = child.stderr.take().map(|stderr| {
            spawn_stderr_reader(
                stderr,
                progress_gate.0.clone(),
                stderr_tail.clone(),
                target_name.clone(),
            )
        });

        let watch = StartupWatch {
            client,
            port,
            api_key: api_key.as_deref(),
            model_alias: capabilities.model_alias,
            cancel,
            target_name: &target_name,
            progress_gate: &progress_gate,
            stderr_tail: &stderr_tail,
        };
        let ready = watch
            .wait_until_ready(&mut child, &mut stderr_reader, &mut model_id, outcome)
            .await?;
        watch
            .conclude(ready, &mut child, &mut stderr_reader)
            .await?;

        // Dropping the join handle detaches the reader; stderr must continue
        // draining for the entire lifetime of the running server.
        drop(stderr_reader);
        emit_load_progress(
            "ready",
            &target_name,
            Some(100),
            format!("{target_name} ready"),
        );

        let identity = Arc::new(());
        *guard = Some(ActiveRuntime {
            identity: identity.clone(),
            model_id,
            api_key,
            shared_context: shared_context
                .then(|| Arc::new(Semaphore::new(config.context_size as usize))),
            config,
            slots,
            port,
            child,
            _model_file_locks: model_file_locks,
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: cpu_moe_retry,
            moe_requested_cpu_layers,
            moe_requested_expert_weight_bytes,
            mtp_enabled: outcome.mtp_attempted,
            memory_history: RuntimeMemoryHistory::default(),
            buffers: stderr_tail
                .lock()
                .map(|tail| tail.buffers)
                .unwrap_or_default(),
        });
        self.monitor_memory(identity.clone());
        self.monitor_runtime(identity);
        Ok(port)
    }
}
