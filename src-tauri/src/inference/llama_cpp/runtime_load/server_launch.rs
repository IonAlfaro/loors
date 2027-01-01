//! The command line of `llama-server` and the wait until it is ready.

use crate::inference::llama_cpp::load_plan::{
    initial_hardware_budget, initial_storage_pressure, initial_storage_shortfall, mtp_eligible,
    preventive_expert_mode, suggested_expert_prefix, LoadOutcome, MoeOffload, RuntimeCapabilities,
};
use crate::inference::llama_cpp::local_api::{authenticate_local, runtime_random_token};
use crate::inference::llama_cpp::model_identity::runtime_reported_model_id;
use crate::inference::llama_cpp::probe::{check_load_cancel, wait_or_cancel};
use crate::inference::llama_cpp::progress::{
    emit_load_progress, emit_stderr_progress, finish_startup_diagnostics, BoundedStderrLine,
    LoadProgressGate, StartupDiagnostics,
};
use crate::inference::llama_cpp::request_options::bounded_tokenizer_json;
use crate::inference::llama_cpp::validation::short_model_name;
use crate::inference::llama_cpp::ActiveRuntime;
use crate::inference::{ModelError, ModelLoadConfig};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

/// Reads the model's storage needs against the machine's memory: `Some((under_pressure,
/// suggested_expert_layers))`, or `None` when it cannot be estimated.
pub(super) async fn estimate_storage_pressure(
    config: &ModelLoadConfig,
    model_file: &str,
    slots: Option<u32>,
    capabilities: &RuntimeCapabilities,
    can_suggest_experts: bool,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<(bool, Option<u64>)>, ModelError> {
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
pub(super) fn announce_storage_pressure(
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
pub(super) async fn expert_weight_bytes(
    model_file: &str,
    cpu_moe_retry: MoeOffload,
    requested: Option<u64>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<u64>, ModelError> {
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
pub(super) async fn stop_active_runtime(current: &mut ActiveRuntime) -> Result<(), String> {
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
pub(super) struct ServerLaunch<'a> {
    pub(super) config: &'a ModelLoadConfig,
    pub(super) model_file: &'a str,
    pub(super) port: u16,
    pub(super) slots: Option<u32>,
    pub(super) capabilities: &'a RuntimeCapabilities,
    pub(super) api_key_file: Option<&'a tempfile::NamedTempFile>,
    pub(super) gpu_args: Vec<String>,
    pub(super) moe_args: &'a [String],
    pub(super) cpu_moe_retry: MoeOffload,
    pub(super) allow_mtp: bool,
    pub(super) extra_args: Vec<String>,
    pub(super) shared_context: bool,
    pub(super) target_name: &'a str,
}

/// The llama-server command and the model id the server is expected to report.
pub(super) fn build_server_command(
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
    let mut cmd = crate::host_env::host(Command::new(&config.binary_path));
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
    // Buffer allocation sizes are suppressed at the runtime’s default verbosity.
    if cfg!(feature = "desktop") && capabilities.log_verbosity {
        cmd.args(["--log-verbosity", "4"]);
    }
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
        && !config.disable_mtp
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

/// Errors logged for one running server, so that one that repeats itself cannot fill the log.
const MAX_SERVER_ERRORS: usize = 40;

/// llama-server marks each line with its level: `0.12.345.678 E srv  update_slots: …`.
fn is_server_error(line: &str) -> bool {
    line.split_whitespace().take(3).any(|word| word == "E")
        || line.starts_with("radv/amdgpu: Not enough memory for command submission")
}

#[cfg(test)]
#[test]
fn only_error_lines_of_the_server_are_logged() {
    assert!(is_server_error(
        "0.19.700.331 E srv  update_slots: Compute error."
    ));
    assert!(is_server_error(
        "radv/amdgpu: Not enough memory for command submission."
    ));
    assert!(!is_server_error(
        "0.19.700.331 I srv  server_on_li: listening on E"
    ));
}

/// The desktop app has a log of its own; without it, what the server says goes to stderr.
fn log_server_error(line: &str) {
    #[cfg(feature = "desktop")]
    let _ = crate::diagnostics::record("ERROR", "llama-server", &crate::diagnostics::reason(line));
    #[cfg(not(feature = "desktop"))]
    log::info!("{line}");
}

/// Turns llama-server's stderr into load progress and keeps a bounded tail for diagnostics.
pub(super) fn spawn_stderr_reader(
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
        let mut logged = 0;

        while let Ok(n) = reader.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            if let Ok(mut diagnostics) = tail_clone.lock() {
                diagnostics.last_output = Some(tokio::time::Instant::now());
            }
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

                // Once it is running, nothing else reports what the server complains about.
                let running = gate.lock().is_ok_and(|open| !*open);
                if running && logged < MAX_SERVER_ERRORS && is_server_error(&line) {
                    logged += 1;
                    log_server_error(&line);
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

/// How long llama-server may stay silent while it starts: compiling the shaders of a graphics
/// card for the first time takes a while and says nothing.
const STARTUP_SILENCE: Duration = Duration::from_secs(180);
/// How long it may take in all. Tens of gigabytes on a slow disk need many minutes.
const STARTUP_LIMIT: Duration = Duration::from_secs(30 * 60);

fn startup_deadline(
    started: tokio::time::Instant,
    last_output: Option<tokio::time::Instant>,
) -> tokio::time::Instant {
    (last_output.unwrap_or(started).max(started) + STARTUP_SILENCE).min(started + STARTUP_LIMIT)
}

#[cfg(test)]
#[test]
fn a_model_that_keeps_loading_is_given_more_time() {
    let started = tokio::time::Instant::now();
    let after = |secs| started + Duration::from_secs(secs);
    assert_eq!(startup_deadline(started, None), after(180));
    assert_eq!(startup_deadline(started, Some(after(170))), after(350));
    assert_eq!(startup_deadline(started, Some(after(1790))), after(1800));
}

/// What is needed to watch a freshly spawned llama-server until it serves the model.
#[derive(Clone, Copy)]
pub(super) struct StartupWatch<'a> {
    pub(super) client: &'a reqwest::Client,
    pub(super) port: u16,
    pub(super) api_key: Option<&'a str>,
    pub(super) model_alias: bool,
    pub(super) cancel: Option<&'a Arc<AtomicBool>>,
    pub(super) target_name: &'a str,
    pub(super) progress_gate: &'a LoadProgressGate,
    pub(super) stderr_tail: &'a Arc<std::sync::Mutex<StartupDiagnostics>>,
}

impl StartupWatch<'_> {
    /// Polls the health endpoint until the server answers for our model. `Ok(false)` means it
    /// was cancelled or timed out; an exited process is an error.
    pub(super) async fn wait_until_ready(
        self,
        child: &mut tokio::process::Child,
        stderr_reader: &mut Option<tokio::task::JoinHandle<()>>,
        model_id: &mut String,
        outcome: &mut LoadOutcome,
    ) -> Result<bool, ModelError> {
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
        let started = tokio::time::Instant::now();
        // Polling every 100ms so user cancellation stops loading immediately.
        loop {
            let (last_output, vulkan_device_lost) = stderr_tail
                .lock()
                .map(|tail| (tail.last_output, tail.vulkan_device_lost))
                .unwrap_or_default();
            if vulkan_device_lost {
                break;
            }
            let deadline = startup_deadline(started, last_output);
            if tokio::time::Instant::now() >= deadline {
                break;
            }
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
                )
                .into());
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
    pub(super) async fn conclude(
        self,
        ready: bool,
        child: &mut tokio::process::Child,
        stderr_reader: &mut Option<tokio::task::JoinHandle<()>>,
    ) -> Result<(), ModelError> {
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
            return Err(ModelError::Cancelled);
        }
        let vulkan_device_lost = stderr_tail.lock().is_ok_and(|tail| tail.vulkan_device_lost);
        if !ready || vulkan_device_lost {
            let _ = child.kill().await;
            let _ = child.wait().await;
            finish_startup_diagnostics(stderr_reader).await;
            let (tail, hint, vulkan_device_lost) = stderr_tail
                .lock()
                .map(|b| (b.report(), b.hint(), b.vulkan_device_lost))
                .unwrap_or_default();
            if vulkan_device_lost {
                let message = "Vulkan lost the GPU during model startup. On AMD integrated graphics, try --no-host in Additional CLI flags.";
                emit_load_progress("error", target_name, None, message);
                return Err(format!("{message}\n{tail}").into());
            }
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
                "Timeout waiting for llama-server to load the GGUF model.\n{tail}"
            )
            .into());
        }

        Ok(())
    }
}
