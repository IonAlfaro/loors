use super::*;

/// What the expert-offload recovery needs from the load that just failed.
struct ExpertRecovery<'a> {
    config: &'a ModelLoadConfig,
    retry_config: &'a ModelLoadConfig,
    slots: Option<u32>,
    cancel: Option<&'a Arc<AtomicBool>>,
    suggested_experts: Option<u64>,
    preventive_moe: Option<MoeOffload>,
}

impl LlamaCppManager {
    // The caller must hold admission and the exclusive lease. Both explicit
    // reloads and agent-driven switches use this transaction. Never return the
    // restored server as if it were the requested model.
    pub(super) async fn replace_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<u16, String> {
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
        let cancelled = error == "__CANCELLED__" || check_load_cancel(cancel).is_err();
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
                    Err("__CANCELLED__".into())
                } else {
                    Err(format!("{error}\nPrevious model restored."))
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
                    Err("__CANCELLED__".into())
                } else {
                    Err(format!(
                        "{error}\nCould not restore previous model: {restore_error}"
                    ))
                }
            }
        }
    }

    pub(super) async fn replace_runtime_inner(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        cold_load: bool,
    ) -> Result<u16, String> {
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
        if error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
            return Err("__CANCELLED__".into());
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
                    config.clone(),
                    slots,
                    cancel,
                    LoadAttempt::new(true, MoeOffload::None),
                    &mut outcome,
                    &mut error,
                    "Normal placement retry failed",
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
                    config.clone(),
                    slots,
                    cancel,
                    LoadAttempt::new(false, MoeOffload::None),
                    &mut outcome,
                    &mut error,
                    "Non-MTP retry failed",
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
                    retry,
                    slots,
                    cancel,
                    LoadAttempt::new(false, MoeOffload::None),
                    &mut outcome,
                    &mut error,
                    "Reduced-microbatch retry failed",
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
    #[allow(clippy::too_many_arguments)]
    async fn retry_load(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        attempt: LoadAttempt<'_>,
        outcome: &mut LoadOutcome,
        error: &mut String,
        failure: &str,
    ) -> Result<Option<u16>, String> {
        match self
            .load_runtime(config, slots, cancel, attempt, outcome)
            .await
        {
            Ok(port) => Ok(Some(port)),
            Err(retry_error) => {
                if retry_error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
                    return Err("__CANCELLED__".into());
                }
                *error = format!(
                    "{error}
{failure}: {retry_error}"
                );
                Ok(None)
            }
        }
    }

    /// Retries the load with the routed experts moved to CPU, as far as the host's memory allows.
    async fn recover_with_cpu_experts(
        &self,
        request: ExpertRecovery<'_>,
        error: &mut String,
    ) -> Result<Option<u16>, String> {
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
                                if retry_error == "__CANCELLED__"
                                    || check_load_cancel(cancel).is_err()
                                {
                                    return Err("__CANCELLED__".into());
                                }
                                *error =
                                    format!("{error}\nCPU expert offload retry: {retry_error}");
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
                *error = format!("{error}\nCPU expert offload preflight: {lock_error}");
            }
        }
        Ok(None)
    }

    pub(super) async fn load_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        attempt: LoadAttempt<'_>,
        outcome: &mut LoadOutcome,
    ) -> Result<u16, String> {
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
            return Err("__CANCELLED__".into());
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

        let mut child = cmd.spawn().map_err(|e| {
            emit_load_progress("error", &target_name, None, "Could not start llama-server");
            format!("Could not start llama-server ({}): {e}", config.binary_path)
        })?;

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
        });
        self.monitor_memory(identity.clone());
        self.monitor_runtime(identity);
        Ok(port)
    }
}

/// Reads the model's storage needs against the machine's memory: `Some((under_pressure,
/// suggested_expert_layers))`, or `None` when it cannot be estimated.
async fn estimate_storage_pressure(
    config: &ModelLoadConfig,
    model_file: &str,
    slots: Option<u32>,
    capabilities: &RuntimeCapabilities,
    can_suggest_experts: bool,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<(bool, Option<u64>)>, String> {
    let path = std::path::PathBuf::from(model_file);
    let projector = config.mmproj_path.clone();
    let context_tokens = u64::from(config.context_size);
    let sequences = slots.map(|n| {
        if n == 0 && capabilities.unified_context {
            2
        } else {
            u64::from(n.max(1))
        }
    });
    let cache_k = config.cache_type_k.trim().to_owned();
    let cache_v = config.cache_type_v.trim().to_owned();
    let pressure = wait_or_cancel(
        async move {
            tokio::task::spawn_blocking(move || {
                let mut bytes = crate::inference::gguf_metadata::model_file_storage_bytes(&path)?;
                if let Some(projector) = projector.as_deref() {
                    bytes = bytes
                        .checked_add(crate::models::gguf_weight_bytes(Path::new(projector))?)?;
                }
                let context = crate::inference::gguf_metadata::read_metadata(&path).and_then(|m| {
                    if cache_k.is_empty() || cache_v.is_empty() || context_tokens == 0 {
                        return None;
                    }
                    if let Some(n) = sequences {
                        m.context_storage_bytes(context_tokens, n, &cache_k, &cache_v)
                    } else if m.nextn_predict_layers.is_none() {
                        // Dense KV depends on total context, not on the unknown default slot count.
                        m.kv_bytes_per_token(&cache_k, &cache_v)?
                            .checked_mul(context_tokens)
                    } else {
                        None
                    }
                });
                let bytes = match context {
                    Some(context) => bytes.checked_add(context)?,
                    None => bytes,
                };
                let hardware = crate::hardware::detect_hardware_profile();
                let (available, measured_dedicated) = initial_hardware_budget(&hardware)?;
                let pressure = initial_storage_pressure(bytes, available)?;
                let suggested =
                    if pressure && can_suggest_experts && measured_dedicated && context.is_some() {
                        (|| {
                            let host = hardware.available_ram_mb?;
                            let shortfall = initial_storage_shortfall(bytes, available)?;
                            let layers =
                                crate::inference::gguf_metadata::aggregate_expert_storage(&path)?;
                            suggested_expert_prefix(&layers, shortfall, host)
                        })()
                    } else {
                        None
                    };
                Some((pressure, suggested))
            })
            .await
            .ok()
            .flatten()
        },
        cancel,
    )
    .await?;
    Ok(pressure)
}

/// Tells the user placement may be needed and, when the runtime lacks native fitting, applies
/// the budgeted CPU expert placement.
fn announce_storage_pressure(
    config: &ModelLoadConfig,
    capabilities: &RuntimeCapabilities,
    suggested: Option<u64>,
    preventive_config: Option<(&mut Option<u64>, &mut Option<MoeOffload>)>,
    cpu_moe_retry: &mut MoeOffload,
) {
    emit_load_progress("starting", &short_model_name(&config.model_path), Some(5),
                    "Model and estimated context storage may approach available memory. Automatic placement may be needed.");
    if let Some(layers) = suggested {
        emit_load_progress(
            "starting",
            &short_model_name(&config.model_path),
            Some(5),
            format!("Estimated CPU expert placement candidate: {layers} initial layers."),
        );
    }
    if let Some((expert_candidate, attempted_placement)) = preventive_config {
        *expert_candidate = suggested;
        if let Some(mode) = preventive_expert_mode(capabilities, suggested) {
            *cpu_moe_retry = mode;
            *attempted_placement = Some(mode);
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(5),
                "Native fitting unavailable. Applying budgeted CPU expert placement.",
            );
        }
    }
}

/// Storage taken by the routed experts that CPU offload would move, read from the GGUF.
async fn expert_weight_bytes(
    model_file: &str,
    cpu_moe_retry: MoeOffload,
    requested: Option<u64>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<u64>, String> {
    let path = std::path::PathBuf::from(model_file);
    let full = cpu_moe_retry == MoeOffload::Full;
    wait_or_cancel(
        async move {
            tokio::task::spawn_blocking(move || {
                let layers = crate::inference::gguf_metadata::aggregate_expert_storage(&path)?;
                let count = if full {
                    layers.len() as u64
                } else {
                    requested?
                };
                crate::inference::gguf_metadata::routed_prefix_storage_bytes(&layers, count)
            })
            .await
            .ok()
            .flatten()
        },
        cancel,
    )
    .await
}

/// Stops the model that is currently loaded so its memory is free for the next one.
async fn stop_active_runtime(current: &mut ActiveRuntime) -> Result<(), String> {
    let prev_name = short_model_name(&current.config.model_path);
    emit_load_progress(
        "unloading",
        &prev_name,
        Some(5),
        format!("Unloading {prev_name} from VRAM…"),
    );
    if let Err(error) = current.child.kill().await {
        if !matches!(current.child.try_wait(), Ok(Some(_))) {
            return Err(format!("Could not stop previous model: {error}"));
        }
    }
    current
        .child
        .wait()
        .await
        .map_err(|e| format!("Could not reap previous model: {e}"))?;
    Ok(())
}

/// Everything the llama-server command line is built from.
struct ServerLaunch<'a> {
    config: &'a ModelLoadConfig,
    model_file: &'a str,
    port: u16,
    slots: Option<u32>,
    capabilities: &'a RuntimeCapabilities,
    api_key_file: Option<&'a tempfile::NamedTempFile>,
    gpu_args: Vec<String>,
    moe_args: &'a [String],
    cpu_moe_retry: MoeOffload,
    allow_mtp: bool,
    extra_args: Vec<String>,
    shared_context: bool,
    target_name: &'a str,
}

/// The llama-server command and the model id the server is expected to report.
fn build_server_command(
    launch: ServerLaunch<'_>,
    outcome: &mut LoadOutcome,
) -> Result<(Command, String), String> {
    let ServerLaunch {
        config,
        model_file,
        port,
        slots,
        capabilities,
        api_key_file,
        gpu_args,
        moe_args,
        cpu_moe_retry,
        allow_mtp,
        extra_args,
        shared_context,
        target_name,
    } = launch;
    let mut cmd = Command::new(&config.binary_path);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    cmd.args([
        "--model",
        model_file,
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "--ctx-size",
        &config.context_size.to_string(),
        "--jinja",
    ]);
    // A per-start alias lets us distinguish our child from a different
    // HTTP listener that acquired the released ephemeral port.
    let model_id = if capabilities.model_alias {
        let alias = format!("loors-{}", runtime_random_token()?);
        cmd.args(["--alias", alias.as_str()]);
        alias
    } else {
        model_file.to_string()
    };
    if let Some(file) = api_key_file {
        cmd.arg("--api-key-file").arg(file.path());
    } else {
        emit_load_progress("starting", target_name, Some(10),
                "Legacy runtime does not support private API key files; local endpoint is not authenticated.");
    }
    cmd.args(gpu_args);
    if !moe_args.is_empty() {
        cmd.args(moe_args);
        emit_load_progress(
            "starting",
            target_name,
            Some(10),
            "Starting with MoE expert weights in CPU memory",
        );
    }
    if cpu_moe_retry == MoeOffload::None
        && allow_mtp
        && capabilities.mtp
        && config.mmproj_path.is_none()
        && slots.is_none_or(|n| n == 1)
        && crate::inference::gguf_metadata::read_metadata(Path::new(model_file))
            .is_some_and(|m| mtp_eligible(capabilities, &m, slots, false))
    {
        cmd.args(["--spec-type", "draft-mtp"]);
        // Some llama-server versions choose multiple slots by default.
        // MTP is currently admitted only for single-slot runtimes.
        if slots.is_none() {
            cmd.args(["--parallel", "1"]);
        }
        outcome.mtp_attempted = true;
        emit_load_progress(
            "starting",
            target_name,
            Some(10),
            "Enabling native MTP speculative decoding",
        );
    }
    if config.gpu_layers == crate::inference::GPU_LAYERS_AUTO && cpu_moe_retry == MoeOffload::None {
        let message = if capabilities.auto_gpu_layers && capabilities.fit {
            "Automatically fitting GPU layers using llama.cpp"
        } else {
            "Native GPU fitting unavailable; using legacy GPU layer setting"
        };
        emit_load_progress("starting", target_name, Some(10), message);
    }
    if config.flash_attn {
        cmd.args(["--flash-attn", "on"]);
    } else {
        cmd.args(["--flash-attn", "off"]);
    }
    if !config.cache_type_k.trim().is_empty() {
        cmd.args(["--cache-type-k", config.cache_type_k.trim()]);
    }
    if !config.cache_type_v.trim().is_empty() {
        cmd.args(["--cache-type-v", config.cache_type_v.trim()]);
    }
    if config.batch_size > 0 {
        cmd.args(["-b", &config.batch_size.to_string()]);
    }
    if config.ubatch_size > 0 {
        cmd.args(["-ub", &config.ubatch_size.to_string()]);
    }
    if config.threads > 0 {
        cmd.args(["-t", &config.threads.to_string()]);
    }
    if config.mlock {
        cmd.arg("--mlock");
    }
    if config.no_mmap {
        cmd.arg("--no-mmap");
    }
    cmd.args(extra_args);
    if slots == Some(0) {
        let message = if shared_context {
            "Using a shared context window for concurrent agent requests"
        } else {
            "Unified context unavailable; agent requests will run one at a time"
        };
        emit_load_progress("starting", target_name, Some(10), message);
    }
    if let Some(slots) = slots {
        let parallelism = if shared_context { 2 } else { slots.max(1) };
        cmd.args(["--parallel", &parallelism.to_string(), "--cont-batching"]);
        if shared_context {
            cmd.args(["--kv-unified", "--no-context-shift"]);
        }
    }
    if let Some(ref mmproj) = config.mmproj_path {
        cmd.args(["--mmproj", mmproj]);
    }
    cmd.stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok((cmd, model_id))
}

/// Turns llama-server's stderr into load progress and keeps a bounded tail for diagnostics.
fn spawn_stderr_reader(
    stderr: tokio::process::ChildStderr,
    gate: Arc<std::sync::Mutex<bool>>,
    tail_clone: Arc<std::sync::Mutex<StartupDiagnostics>>,
    model_for_log: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut reader = stderr;
        let mut buf = [0u8; 512];
        let mut pending_line = BoundedStderrLine::default();
        let mut dot_count: u32 = 0;
        let mut last_pct: u8 = 10;

        while let Ok(n) = reader.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            // llama.cpp prints progress dots '.' during tensor loading
            let dots_in_chunk = chunk.iter().filter(|&&byte| byte == b'.').count() as u32;
            if dots_in_chunk > 0 && last_pct < 82 {
                dot_count = dot_count.saturating_add(dots_in_chunk);
                // Typical GGUF load prints ~40-80 dots; ease smoothly 16% -> 82%
                let next_pct = (16 + ((dot_count.min(66)) as u8)).min(82);
                if next_pct > last_pct {
                    last_pct = next_pct;
                    emit_stderr_progress(
                        &gate,
                        &model_for_log,
                        last_pct,
                        format!("Loading tensors to GPU ({last_pct}%)…"),
                    );
                }
            }

            for &byte in chunk {
                let Some(line) = pending_line.push(byte) else {
                    continue;
                };
                let lower = line.to_lowercase();
                if lower.contains("llama_model_loader") && last_pct < 16 {
                    last_pct = 16;
                    emit_stderr_progress(&gate, &model_for_log, last_pct, "Reading GGUF metadata…");
                } else if lower.contains("offloaded") && lower.contains("layers") && last_pct < 85 {
                    last_pct = 85;
                    emit_stderr_progress(
                        &gate,
                        &model_for_log,
                        last_pct,
                        format!("Layers offloaded to GPU ({last_pct}%)…"),
                    );
                } else if (lower.contains("kv_cache")
                    || lower.contains("create_context")
                    || lower.contains("graph_reserve"))
                    && last_pct < 92
                {
                    last_pct = 92;
                    emit_stderr_progress(
                        &gate,
                        &model_for_log,
                        last_pct,
                        "Allocating KV cache and context…",
                    );
                } else if (lower.contains("warming up")
                    || lower.contains("server is listening")
                    || lower.contains("model loaded"))
                    && last_pct < 97
                {
                    last_pct = 97;
                    emit_stderr_progress(
                        &gate,
                        &model_for_log,
                        last_pct,
                        "Finalizing initialization…",
                    );
                }

                if let Ok(mut diagnostics) = tail_clone.lock() {
                    diagnostics.record(line);
                }
            }
        }
        if let Some(line) = pending_line.finish() {
            if let Ok(mut diagnostics) = tail_clone.lock() {
                diagnostics.record(line);
            }
        }
    })
}

/// What is needed to watch a freshly spawned llama-server until it serves the model.
#[derive(Clone, Copy)]
struct StartupWatch<'a> {
    client: &'a reqwest::Client,
    port: u16,
    api_key: Option<&'a str>,
    model_alias: bool,
    cancel: Option<&'a Arc<AtomicBool>>,
    target_name: &'a str,
    progress_gate: &'a LoadProgressGate,
    stderr_tail: &'a Arc<std::sync::Mutex<StartupDiagnostics>>,
}

impl StartupWatch<'_> {
    /// Polls the health endpoint until the server answers for our model. `Ok(false)` means it
    /// was cancelled or timed out; an exited process is an error.
    async fn wait_until_ready(
        self,
        child: &mut tokio::process::Child,
        stderr_reader: &mut Option<tokio::task::JoinHandle<()>>,
        model_id: &mut String,
        outcome: &mut LoadOutcome,
    ) -> Result<bool, String> {
        let StartupWatch {
            client,
            port,
            api_key,
            model_alias,
            cancel,
            target_name,
            progress_gate,
            stderr_tail,
        } = self;
        let health_url = format!("http://127.0.0.1:{port}/health");
        let mut ready = false;
        // Allow up to 180 seconds for large GGUF models and first-time Vulkan/CUDA shader compilation,
        // polling every 100ms so user cancellation stops loading immediately.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        while tokio::time::Instant::now() < deadline {
            if check_load_cancel(cancel).is_err() {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                progress_gate.close();
                finish_startup_diagnostics(stderr_reader).await;
                let (clean_tail, hint, retryable) = stderr_tail
                    .lock()
                    .map(|b| (b.report(), b.hint(), b.retryable_gpu_oom()))
                    .unwrap_or_default();
                // Only a terminated process with explicit GPU OOM evidence
                // is eligible. A health timeout alone never triggers a retry.
                outcome.gpu_oom = retryable && !status.success();
                emit_load_progress(
                    "error",
                    target_name,
                    None,
                    if hint.is_empty() {
                        format!("Error loading {target_name}")
                    } else {
                        hint.to_owned()
                    },
                );
                return Err(format!(
                    "llama-server exited unexpectedly while loading the model (code {:?}).\n{clean_tail}",
                    status.code()
                ));
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let response = wait_or_cancel(
                authenticate_local(client.get(&health_url), api_key)
                    .timeout(remaining.min(Duration::from_secs(2)))
                    .send(),
                cancel,
            )
            .await;
            match response {
                Err(_) => break,
                Ok(Ok(resp)) if resp.status().is_success() => {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let matched = wait_or_cancel(
                        async {
                            let response = authenticate_local(
                                client.get(format!("http://127.0.0.1:{port}/v1/models")),
                                api_key,
                            )
                            .timeout(remaining.min(Duration::from_secs(2)))
                            .send()
                            .await
                            .ok()?;
                            let models = bounded_tokenizer_json(response).await?;
                            runtime_reported_model_id(&models, &*model_id, model_alias)
                                .map(str::to_owned)
                        },
                        cancel,
                    )
                    .await;
                    if matched.is_err() {
                        break;
                    }
                    if let Ok(Some(reported)) = matched {
                        if matches!(child.try_wait(), Ok(None)) {
                            *model_id = reported;
                            ready = true;
                            break;
                        }
                    }
                }
                _ => {}
            }
            if wait_or_cancel(
                tokio::time::sleep_until(
                    (tokio::time::Instant::now() + Duration::from_millis(100)).min(deadline),
                ),
                cancel,
            )
            .await
            .is_err()
            {
                break;
            }
        }
        Ok(ready)
    }

    /// Closes the progress gate and, unless the server is ready, stops it and reports why.
    async fn conclude(
        self,
        ready: bool,
        child: &mut tokio::process::Child,
        stderr_reader: &mut Option<tokio::task::JoinHandle<()>>,
    ) -> Result<(), String> {
        let StartupWatch {
            cancel,
            target_name,
            progress_gate,
            stderr_tail,
            ..
        } = self;
        progress_gate.close();
        if check_load_cancel(cancel).is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            emit_load_progress(
                "cancelled",
                target_name,
                None,
                format!("Cancelled loading {target_name}"),
            );
            return Err("__CANCELLED__".into());
        }
        if !ready {
            let _ = child.kill().await;
            let _ = child.wait().await;
            finish_startup_diagnostics(stderr_reader).await;
            let (tail, hint) = stderr_tail
                .lock()
                .map(|b| (b.report(), b.hint()))
                .unwrap_or_default();
            emit_load_progress(
                "error",
                target_name,
                None,
                if hint.is_empty() {
                    format!("Timeout loading {target_name}")
                } else {
                    hint.to_owned()
                },
            );
            return Err(format!(
                "Timeout (180s) waiting for llama-server to load the GGUF model.\n{tail}"
            ));
        }

        Ok(())
    }
}
