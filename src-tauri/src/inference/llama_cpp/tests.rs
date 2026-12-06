
use super::*;

#[test]
fn memory_retry_only_reduces_default_microbatch_in_auto_gpu_mode() {
    let (config, _) = crate::inference::resolve_load_config_from_profile(
        "unused".into(),
        "test.gguf",
        crate::inference::ModelTuningProfile::default(),
        Some(8192),
        None,
    );
    assert!(memory_retry_config(&config, false).is_none());
    let retry = memory_retry_config(&config, true).unwrap();
    assert_eq!(retry.ubatch_size, 128);
    let mut expected = config.clone();
    expected.ubatch_size = 128;
    assert!(retry == expected);
    assert!(memory_retry_config(&retry, true).is_none());
    let mut manual = config;
    manual.gpu_layers = -1;
    assert!(memory_retry_config(&manual, true).is_none());
    manual.gpu_layers = super::super::GPU_LAYERS_AUTO;
    manual.ubatch_size = 256;
    assert!(memory_retry_config(&manual, true).is_none());
}

#[test]
fn gpu_layer_modes_preserve_explicit_settings_and_legacy_compatibility() {
    let caps = parse_runtime_capabilities("-ngl, --n-gpu-layers N  exact number, 'auto', or 'all'\n-fit, --fit [on|off]\n--kv-unified");
    assert_eq!(
        gpu_args_for_placement(-2, &caps, MoeOffload::None).unwrap(),
        vec!["--n-gpu-layers", "auto", "--fit", "on"]
    );
    assert_eq!(
        gpu_args_for_placement(-2, &caps, MoeOffload::Layers(4)).unwrap(),
        vec!["--n-gpu-layers", "all", "--fit", "off"]
    );
    assert!(caps.unified_context);
    assert_eq!(
        gpu_layer_args(-2, &caps).unwrap(),
        vec!["--n-gpu-layers", "auto", "--fit", "on"]
    );
    assert_eq!(
        gpu_layer_args(-1, &caps).unwrap(),
        vec!["--n-gpu-layers", "all", "--fit", "off"]
    );
    assert_eq!(
        gpu_layer_args(0, &caps).unwrap(),
        vec!["--n-gpu-layers", "0", "--fit", "off"]
    );
    assert_eq!(
        gpu_layer_args(24, &caps).unwrap(),
        vec!["--n-gpu-layers", "24", "--fit", "off"]
    );
    let legacy = parse_runtime_capabilities("--n-gpu-layers N\n--fit-ctx N");
    assert_eq!(
        gpu_layer_args(-2, &legacy).unwrap(),
        vec!["--n-gpu-layers", "-1"]
    );
    assert!(gpu_layer_args(-3, &caps).is_err());
}

#[test]
fn runtime_capabilities_handle_wrapped_help_and_ignore_unrelated_options() {
    let wrapped = parse_runtime_capabilities(
            "-ngl, --gpu-layers, --n-gpu-layers N\n    maximum GPU layers: 'auto',\n    or 'all'\n-fit, --fit [on|off]\n--kv-unified");
    assert!(wrapped.auto_gpu_layers && wrapped.fit && wrapped.unified_context);
    let unrelated = parse_runtime_capabilities(
        "--n-gpu-layers N\n    maximum GPU layers\n--other auto all\n--fit-ctx N",
    );
    assert!(!unrelated.auto_gpu_layers && !unrelated.fit);
    let alias = parse_runtime_capabilities("--gpu-layers N  auto or all\n--fit [on|off]");
    assert!(alias.auto_gpu_layers && alias.fit);
    assert_eq!(
        gpu_layer_args(8, &unrelated).unwrap(),
        vec!["--n-gpu-layers", "8"]
    );
}

#[test]
fn mtp_eligibility_rejects_unsupported_model_and_parallel_modes() {
    let caps = parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]");
    let mut model = super::super::gguf_metadata::GgufMetadata {
        architecture: "qwen35".into(),
        nextn_predict_layers: Some(1),
        ..Default::default()
    };
    assert!(mtp_eligible(&caps, &model, None, false));
    assert!(mtp_eligible(&caps, &model, Some(1), false));
    assert!(!mtp_eligible(&caps, &model, Some(0), false));
    assert!(!mtp_eligible(&caps, &model, Some(2), false));
    assert!(!mtp_eligible(&caps, &model, None, true));
    assert!(!mtp_eligible(
        &RuntimeCapabilities::default(),
        &model,
        None,
        false
    ));
    model.architecture = "qwen35moe".into();
    assert!(mtp_eligible(&caps, &model, None, false));
    model.nextn_predict_layers = None;
    assert!(!mtp_eligible(&caps, &model, None, false));
    model.nextn_predict_layers = Some(0);
    assert!(!mtp_eligible(&caps, &model, None, false));
    model.nextn_predict_layers = Some(1);
    model.architecture = "llama".into();
    assert!(!mtp_eligible(&caps, &model, None, false));
}

#[test]
fn moe_offload_arguments_require_valid_metadata_and_runtime_support() {
    let caps = parse_runtime_capabilities("--cpu-moe\n--n-cpu-moe N");
    let mut model = super::super::gguf_metadata::GgufMetadata {
        architecture: "qwen35moe".into(),
        block_count: Some(48),
        expert_count: Some(256),
        expert_used_count: Some(8),
        ..Default::default()
    };
    assert_eq!(
        moe_offload_args(MoeOffload::Layers(6), &caps, &model),
        Some(vec!["--n-cpu-moe".into(), "6".into()])
    );
    assert_eq!(
        moe_offload_args(MoeOffload::Layers(12), &caps, &model),
        Some(vec!["--n-cpu-moe".into(), "12".into()])
    );
    assert_eq!(
        moe_offload_args(MoeOffload::Full, &caps, &model),
        Some(vec!["--cpu-moe".into()])
    );
    assert!(moe_offload_args(
        MoeOffload::Layers(12),
        &RuntimeCapabilities::default(),
        &model
    )
    .is_none());
    assert!(moe_offload_args(MoeOffload::None, &caps, &model).is_none());
    model.block_count = Some(4097);
    assert!(moe_offload_args(MoeOffload::Layers(12), &caps, &model).is_none());
    model.block_count = Some(2);
    assert_eq!(
        moe_offload_args(MoeOffload::Layers(1), &caps, &model),
        Some(vec!["--n-cpu-moe".into(), "1".into()])
    );
    model.expert_used_count = Some(257);
    assert!(moe_offload_args(MoeOffload::Full, &caps, &model).is_none());
    model.expert_used_count = None;
    assert!(moe_offload_args(MoeOffload::Layers(12), &caps, &model).is_none());
}

#[test]
fn moe_capabilities_distinguish_full_and_partial_offload() {
    let caps = parse_runtime_capabilities("-cmoe, --cpu-moe\n-ncmoe, --n-cpu-moe N");
    assert!(caps.cpu_moe && caps.n_cpu_moe);
    let full = parse_runtime_capabilities("--cpu-moe");
    assert!(full.cpu_moe && !full.n_cpu_moe);
    let partial = parse_runtime_capabilities("--n-cpu-moe N");
    assert!(!partial.cpu_moe && partial.n_cpu_moe);
    let unrelated = parse_runtime_capabilities("--cpu-moe-other\n--other --n-cpu-moe-description");
    assert!(!unrelated.cpu_moe && !unrelated.n_cpu_moe);
    let legacy = parse_runtime_capabilities("--other N\n    mentions --cpu-moe and --n-cpu-moe");
    assert!(!legacy.cpu_moe && !legacy.n_cpu_moe);
}

#[test]
fn mtp_capability_requires_explicit_spec_type_mode() {
    assert!(parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]").mtp);
    assert!(parse_runtime_capabilities("--spec-type TYPE\n    none, draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type TYPE [none,draft]\n--other draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type-other draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type TYPE [draft-mtp-other]").mtp);
    assert!(!parse_runtime_capabilities("").mtp);
}

#[test]
fn generation_watchdog_requires_semantic_progress_before_deadline() {
    let start = tokio::time::Instant::now();
    let mut watchdog = GenerationWatchdog::new(start);
    assert!(watchdog.check(start + Duration::from_secs(299)).is_ok());
    assert!(watchdog.check(start + GENERATION_IDLE_TIMEOUT).is_err());
    watchdog.progress(start + Duration::from_secs(200));
    assert!(watchdog.check(start + Duration::from_secs(301)).is_ok());
    assert!(watchdog.check(start + Duration::from_secs(500)).is_err());
}

#[tokio::test]
async fn generation_watchdog_interrupts_pending_reads_and_respects_cancel() {
    let watchdog = GenerationWatchdog {
        deadline: tokio::time::Instant::now() + Duration::from_millis(20),
    };
    assert!(watchdog
        .next(std::future::pending::<()>(), None)
        .await
        .is_err());
    let cancel = Arc::new(AtomicBool::new(true));
    assert_eq!(
        watchdog
            .next(std::future::ready(()), Some(&cancel))
            .await
            .unwrap_err(),
        "__CANCELLED__"
    );
}

#[tokio::test]
async fn idle_watchdog_requires_consecutive_failures_and_resets_when_busy() {
    let mut watchdog = IdleRuntimeWatchdog::new();
    assert!(!watchdog.probe_due());
    assert!(!watchdog.record_probe(false));
    assert!(!watchdog.record_probe(false));
    watchdog.busy();
    assert!(!watchdog.probe_due());
    assert!(!watchdog.record_probe(false));
    assert!(!watchdog.record_probe(true));
    assert!(!watchdog.record_probe(false));
    assert!(!watchdog.record_probe(false));
    assert!(watchdog.record_probe(false));
}

#[test]
fn startup_memory_diagnostics_survive_tail_eviction() {
    let mut diagnostics = StartupDiagnostics::default();
    diagnostics.record("ggml_cuda: CUDA error: out of memory".into());
    for _ in 0..MAX_STDERR_TAIL + 2 {
        diagnostics.record("other log".into());
    }
    assert!(diagnostics.gpu_memory_failure);
    assert!(diagnostics.retryable_gpu_oom());
    assert!(diagnostics.hint().contains("GPU memory"));
    assert!(!diagnostics.report().contains("ggml_cuda"));
    let mut host = StartupDiagnostics::default();
    host.record("VK_ERROR_OUT_OF_HOST_MEMORY".into());
    assert!(host.host_memory_failure);
    assert!(!host.gpu_memory_failure);
    assert!(!host.retryable_gpu_oom());
    diagnostics.record("VK_ERROR_OUT_OF_HOST_MEMORY".into());
    assert!(!diagnostics.retryable_gpu_oom());
    let mut unknown = StartupDiagnostics::default();
    unknown.record("failed to allocate buffer".into());
    assert!(unknown.allocation_failure);
    assert!(unknown.hint().contains("allocation failed"));
    let mut normal = StartupDiagnostics::default();
    normal.record("GPU buffer size = 100 MiB".into());
    assert!(normal.hint().is_empty());
}

#[test]
fn tool_calls_require_offered_functions_complete_json_and_unique_ids() {
    let tools = json!([{"type":"function","function":{"name":"read_file"}}]);
    let make = |name: &str, args: &str, id: &str| ToolCallParts {
        id: Some(id.to_owned()),
        name: name.to_owned(),
        arguments: args.to_owned(),
    };
    let calls = finalize_tool_calls(
        BTreeMap::from([(0, make("read_file", r#"{"path":"test"}"#, "a"))]),
        Some("tool_calls"),
        Some(&tools),
    )
    .unwrap();
    assert_eq!(calls.len(), 1);
    for (name, args) in [
        ("read_file", "{"),
        ("read_file", "[]"),
        ("", "{}"),
        ("unknown", "{}"),
    ] {
        assert!(finalize_tool_calls(
            BTreeMap::from([(0, make(name, args, "a"))]),
            Some("tool_calls"),
            Some(&tools)
        )
        .is_err());
    }
    assert!(finalize_tool_calls(
        BTreeMap::from([
            (0, make("read_file", "{}", "a")),
            (1, make("read_file", "{}", "a"))
        ]),
        Some("tool_calls"),
        Some(&tools)
    )
    .is_err());
    assert!(finalize_tool_calls(
        BTreeMap::from([(1, make("read_file", "{}", "a"))]),
        Some("tool_calls"),
        Some(&tools)
    )
    .is_err());
    assert!(finalize_tool_calls(BTreeMap::new(), Some("tool_calls"), Some(&tools)).is_err());
    assert!(finalize_tool_calls(
        BTreeMap::from([(0, make("read_file", "{}", "a"))]),
        Some("stop"),
        Some(&tools)
    )
    .is_err());
    // Truncated by the token limit: partial calls are discarded, not an error.
    assert!(finalize_tool_calls(
        BTreeMap::from([(0, make("read_file", "{\"pa", "a"))]),
        Some("length"),
        Some(&tools)
    )
    .unwrap()
    .is_empty());
    assert!(finalize_tool_calls(
        BTreeMap::from([(0, make("read_file", "{}", "a"))]),
        Some("tool_calls"),
        None
    )
    .is_err());
}

#[test]
fn unadvertised_tool_is_rejected_with_safe_recovery_identifier() {
    let tools = json!([{"type":"function","function":{"name":"read_file"}}]);
    let error = finalize_tool_calls(
        BTreeMap::from([(
            0,
            ToolCallParts {
                id: Some("a".into()),
                name: "mcp__news".into(),
                arguments: "{}".into(),
            },
        )]),
        Some("tool_calls"),
        Some(&tools),
    )
    .unwrap_err();
    assert_eq!(rejected_tool_name(&error), Some(Some("mcp__news")));
    assert_eq!(
        rejected_tool_name(&unadvertised_tool_error("bad\nname")),
        Some(None)
    );
    assert_eq!(rejected_tool_name("other transport failure"), None);
}

#[test]
fn sse_limits_reject_oversized_lines_and_aggregate_output() {
    let mut line = Vec::new();
    append_sse_piece(&mut line, &vec![b'x'; MAX_SSE_LINE_BYTES]).unwrap();
    assert!(append_sse_piece(&mut line, b"x").is_err());
    assert_eq!(line.len(), MAX_SSE_LINE_BYTES);
    let mut total = MAX_GENERATED_BYTES - 1;
    count_generated_bytes(&mut total, 1).unwrap();
    assert!(count_generated_bytes(&mut total, 1).is_err());
    assert_eq!(total, MAX_GENERATED_BYTES);
}

#[tokio::test]
async fn local_http_client_does_not_follow_redirects() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 4096];
        let _ = socket.read(&mut request).await.unwrap();
        socket.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{addr}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    });
    let response = build_local_client()
        .unwrap()
        .post(format!("http://{addr}/v1/chat/completions"))
        .body("local-only")
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
    server.await.unwrap();
}

#[test]
fn stderr_buffer_limits_unterminated_lines_and_retains_recent_errors() {
    let mut line = BoundedStderrLine::default();
    for _ in 0..(MAX_STDERR_LINE * 4) {
        assert!(line.push(b'x').is_none());
    }
    assert_eq!(line.bytes.len(), MAX_STDERR_LINE);
    let output = line.push(b'\n').unwrap();
    assert!(output.ends_with(" [truncated]"));
    assert!(line.bytes.is_empty());
    for byte in b"final error" {
        assert!(line.push(*byte).is_none());
    }
    assert_eq!(line.finish().as_deref(), Some("final error"));
    assert!(line.finish().is_none());
    let mut diagnostics = StartupDiagnostics::default();
    for i in 0..25 {
        diagnostics.record(i.to_string());
    }
    assert_eq!(diagnostics.tail.len(), MAX_STDERR_TAIL);
    assert_eq!(diagnostics.tail.first().map(String::as_str), Some("5"));
}

#[test]
fn progress_gate_closes_even_on_drop() {
    let gate = LoadProgressGate::new();
    let observer = gate.0.clone();
    assert!(*observer.lock().unwrap());
    drop(gate);
    assert!(!*observer.lock().unwrap());
}

#[tokio::test]
async fn cancellation_while_waiting_for_admission_does_not_acquire_lock() {
    let mutex = Mutex::new(());
    let held = mutex.lock().await;
    let flag = Arc::new(AtomicBool::new(true));
    assert!(wait_or_cancel(mutex.lock(), Some(&flag)).await.is_err());
    drop(held);
    assert!(mutex.try_lock().is_ok());
    assert!(wait_or_cancel(std::future::ready(7), Some(&flag))
        .await
        .is_err());
    flag.store(false, Ordering::SeqCst);
    assert_eq!(
        wait_or_cancel(std::future::ready(7), Some(&flag))
            .await
            .unwrap(),
        7
    );
}

#[test]
fn extra_args_allow_only_validated_tuning() {
    assert_eq!(
        validated_extra_args("--rope-scaling=linear --rope-scale 2").unwrap(),
        vec!["--rope-scaling", "linear", "--rope-scale", "2"]
    );
    assert!(validated_extra_args("--yarn-ext-factor -1").is_ok());
    for value in ["-1", "0", "4096"] {
        assert!(validated_extra_args(&format!("--reasoning-budget {value}")).is_ok());
    }
    for value in ["-2", "1.5", "2147483648", "--host"] {
        assert!(validated_extra_args(&format!("--reasoning-budget {value}")).is_err());
    }
    for raw in [
        "--host 0.0.0.0",
        "--port=8888",
        "-m other.gguf",
        "--model other.gguf",
        "--mmproj=other.gguf",
        "--ctx-size 99999",
        "--parallel 4",
        "--api-key secret",
        "--jinja",
        "--model-url https://example.com",
        "--rope-scale NaN",
        "--rope-scale inf",
        "--rope-scale --host",
        "--rope-scaling invalid",
        "--rope-scale",
        "--rope-scale 2 --rope-scale=3",
        "--rope-scaling=linear --host=0.0.0.0",
    ] {
        assert!(
            validated_extra_args(raw).is_err(),
            "unexpectedly accepted {raw}"
        );
    }
}

fn gguf_architecture_header(architecture: &str) -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&1u64.to_le_bytes());
    let key = b"general.architecture";
    bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&8u32.to_le_bytes());
    bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
    bytes.extend_from_slice(architecture.as_bytes());
    bytes
}

#[test]
fn model_preflight_rejects_incomplete_shards_and_missing_projectors() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("model-00001-of-00002.GGUF");
    let second = dir.path().join("model-00002-of-00002.GGUF");
    let projector = dir.path().join("mmproj-F16.gguf");
    std::fs::write(&first, b"a").unwrap();
    assert!(validate_model_files(first.to_str().unwrap(), None).is_err());
    std::fs::write(&second, b"b").unwrap();
    assert_eq!(
        validate_model_files(second.to_str().unwrap(), None).unwrap(),
        first.to_str().unwrap()
    );
    assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_err());
    // A file named mmproj is not necessarily a projector.
    std::fs::write(&projector, gguf_architecture_header("llama")).unwrap();
    assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_err());
    std::fs::write(&projector, gguf_architecture_header("clip")).unwrap();
    assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_ok());
    assert!(validate_model_files(projector.to_str().unwrap(), None).is_err());
    let renamed = dir.path().join("encoder.gguf");
    std::fs::rename(&projector, &renamed).unwrap();
    assert!(validate_model_files(first.to_str().unwrap(), renamed.to_str()).is_ok());
    assert!(validate_model_files(renamed.to_str().unwrap(), None).is_err());
}

#[test]
fn observed_memory_peaks_are_independent_and_preserve_known_values() {
    let mut peaks = RuntimeMemoryPeaks::default();
    let amd = crate::hardware::AmdProcessMemory {
        vram_bytes: Some(20),
        gtt_bytes: Some(0),
    };
    let gpu = |bytes| crate::hardware::NvidiaProcessMemory {
        gpu_uuid: "GPU-test".into(),
        used_bytes: bytes,
    };
    let win = |dedicated, shared| crate::hardware::WindowsGpuProcessMemory {
        adapter_id: "luid_0x0_0x1_phys_0".into(),
        dedicated_bytes: dedicated,
        shared_bytes: shared,
    };
    peaks.observe(
        100,
        200,
        Some(250),
        Some(&amd),
        &[gpu(Some(80))],
        &[win(Some(90), Some(5))],
    );
    peaks.observe(90, 300, None, None, &[gpu(None)], &[win(None, Some(10))]);
    peaks.observe(
        120,
        250,
        Some(200),
        Some(&crate::hardware::AmdProcessMemory {
            vram_bytes: Some(10),
            gtt_bytes: Some(40),
        }),
        &[gpu(Some(60))],
        &[],
    );
    assert_eq!(peaks.sample_count, 3);
    assert_eq!(peaks.resident_bytes, 120);
    assert_eq!(peaks.virtual_bytes, 300);
    assert_eq!(peaks.macos_physical_footprint_bytes, Some(250));
    assert_eq!(peaks.amd_vram_bytes, Some(20));
    assert_eq!(peaks.amd_gtt_bytes, Some(40));
    assert_eq!(peaks.nvidia_bytes_by_uuid.get("GPU-test"), Some(&80));
    let windows = &peaks.windows_gpu_by_adapter["luid_0x0_0x1_phys_0"];
    assert_eq!(windows.dedicated_bytes, Some(90));
    assert_eq!(windows.shared_bytes, Some(10));
    assert_eq!(RuntimeMemoryHistory::default().peaks.sample_count, 0);
}

#[test]
fn macos_footprint_handles_invalid_pid() {
    assert!(crate::hardware::macos_process_footprint(u32::MAX).is_none());
    assert!(crate::hardware::macos_process_footprint(0).is_none());
    #[cfg(target_os = "macos")]
    assert!(
        crate::hardware::macos_process_footprint(std::process::id()).is_some_and(|bytes| bytes > 0)
    );
}

#[test]
fn process_memory_sampling_handles_missing_pid() {
    assert!(sample_process_memory(u32::MAX).is_none());
    if let Some((resident, _)) = sample_process_memory(std::process::id()) {
        assert!(resident > 0);
    }
}

#[test]
fn prompt_count_cache_is_bounded_and_keys_include_template_options() {
    let base = json!({"model":"local-gguf","messages":[{"role":"user","content":"hello"}]});
    let key = |body: &Value| prompt_count_key(&prompt_template_inputs(body)).unwrap();
    let original = key(&base);
    let mut changed = base.clone();
    changed["temperature"] = json!(0.8);
    changed["max_tokens"] = json!(2048);
    assert_eq!(key(&changed), original);
    changed["chat_template_kwargs"] = json!({"enable_thinking":false});
    assert_ne!(key(&changed), original);
    changed = base.clone();
    changed["tools"] = json!([{"type":"function","function":{"name":"read_file"}}]);
    assert_ne!(key(&changed), original);
    changed = base.clone();
    changed["messages"][0]["content"] = json!("different");
    assert_ne!(key(&changed), original);

    let mut cache = PromptCountCache::default();
    for n in 0..=MAX_PROMPT_COUNTS {
        cache.insert([n as u8; 32], n as u32);
    }
    assert_eq!(cache.entries.len(), MAX_PROMPT_COUNTS);
    assert_eq!(cache.get(&[0; 32]), None);
    assert_eq!(cache.get(&[1; 32]), Some(1));
    cache.insert([1; 32], 42);
    assert_eq!(cache.entries.len(), MAX_PROMPT_COUNTS);
    assert_eq!(cache.get(&[1; 32]), Some(42));
    let oversized = json!({"messages":[{"content":"x".repeat(MAX_TOKENIZER_JSON_BYTES)}]});
    assert!(prompt_count_key(&prompt_template_inputs(&oversized)).is_none());
}

#[test]
fn shared_context_rejects_prompts_without_generation_space() {
    assert!(required_context_permits(32, Some(32), Some(1)).is_err());
    assert!(required_context_permits(32, Some(33), None).is_err());
    assert!(required_context_permits(0, None, None).is_err());
    assert_eq!(
        required_context_permits(32, Some(31), Some(u32::MAX)),
        Ok(32)
    );
    assert_eq!(required_context_permits(32, Some(5), Some(3)), Ok(8));
    assert_eq!(required_context_permits(32, None, Some(1)), Ok(32));
    assert_eq!(required_context_permits(32, Some(0), Some(0)), Ok(1));
}

#[tokio::test]
async fn shared_context_admits_small_requests_and_queues_full_window_requests() {
    let budget = Arc::new(Semaphore::new(32));
    let first = reserve_shared_context(budget.clone(), 32, Some(5), Some(3))
        .await
        .unwrap();
    let mut second = Box::pin(reserve_shared_context(budget.clone(), 32, Some(6), Some(3)));
    let second_permit = match futures_util::poll!(second.as_mut()) {
        std::task::Poll::Ready(Ok(permit)) => permit,
        other => panic!("small request should fit alongside the first: {other:?}"),
    };
    let mut large = Box::pin(reserve_shared_context(
        budget.clone(),
        32,
        Some(26),
        Some(6),
    ));
    assert!(futures_util::poll!(large.as_mut()).is_pending());

    drop(first);
    assert!(futures_util::poll!(large.as_mut()).is_pending());
    drop(second_permit);
    let full = tokio::time::timeout(Duration::from_secs(1), large)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(budget.available_permits(), 0);

    let mut unknown = Box::pin(reserve_shared_context(budget.clone(), 32, None, Some(1)));
    assert!(futures_util::poll!(unknown.as_mut()).is_pending());
    drop(full);
    let _unknown = tokio::time::timeout(Duration::from_secs(1), unknown)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(budget.available_permits(), 0);
}

#[test]
fn sse_preserves_utf8_across_chunk_boundaries() {
    let input = "data: café 🦀\r\n".as_bytes();
    for split in 0..input.len() {
        let mut buffer = Vec::new();
        assert!(take_sse_piece(&mut buffer, &input[..split])
            .unwrap()
            .is_none());
        assert_eq!(
            take_sse_piece(&mut buffer, &input[split..])
                .unwrap()
                .unwrap()
                .trim(),
            "data: café 🦀"
        );
        assert!(buffer.is_empty());
    }
}

#[test]
fn live_sse_framing_rejects_invalid_utf8_and_oversized_lines() {
    let mut buffer = Vec::new();
    assert!(take_sse_piece(&mut buffer, b"data: \xff")
        .unwrap()
        .is_none());
    assert!(take_sse_piece(&mut buffer, b"\n").is_err());
    assert!(buffer.is_empty());
    assert!(take_sse_piece(&mut buffer, &vec![b'x'; MAX_SSE_LINE_BYTES])
        .unwrap()
        .is_none());
    assert!(take_sse_piece(&mut buffer, b"\n").is_err());
    assert_eq!(buffer.len(), MAX_SSE_LINE_BYTES);
}

#[tokio::test]
async fn runtime_monitor_reaps_exited_child_and_releases_state() {
    let manager = LlamaCppManager::new();
    let (config, _) = crate::inference::resolve_load_config_from_profile(
        "unused".into(),
        "monitor-test.gguf",
        crate::inference::ModelTuningProfile::default(),
        Some(8192),
        None,
    );
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "exit", "7"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 7"]);
        command
    };
    let child = command.kill_on_drop(true).spawn().unwrap();
    let identity = Arc::new(());
    *manager.active.lock().await = Some(ActiveRuntime {
        model_id: "local-gguf".into(),
        api_key: None,
        identity: identity.clone(),
        config,
        slots: None,
        shared_context: None,
        port: 12345,
        child,
        _model_file_locks: Vec::new(),
        prompt_counts: PromptCountCache::default(),
        retry_original: None,
        moe_offload: MoeOffload::None,
        moe_requested_cpu_layers: Some(0),
        moe_requested_expert_weight_bytes: Some(0),
        mtp_enabled: false,
        memory_history: RuntimeMemoryHistory::default(),
    });
    manager.monitor_runtime(Arc::new(()));
    // A watcher for another generation must not clear this runtime.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(manager.active.lock().await.is_some());
    manager.monitor_runtime(identity);
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if manager.active.lock().await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("watcher must reap exited runtime");
}

#[tokio::test]
async fn failed_implicit_switch_reports_failed_rollback_without_serving_wrong_model() {
    let manager = LlamaCppManager::new();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("previous.gguf");
    let candidate = dir.path().join("candidate.gguf");
    std::fs::write(&candidate, b"nonempty test model").unwrap();
    let missing_binary = dir
        .path()
        .join("nonexistent-llama-server")
        .to_string_lossy()
        .into_owned();
    let profile = crate::inference::ModelTuningProfile {
        gpu_layers: 0,
        ..Default::default()
    };
    let (previous, _) = crate::inference::resolve_load_config_from_profile(
        missing_binary.clone(),
        missing.to_str().unwrap(),
        profile.clone(),
        Some(8192),
        None,
    );
    let (next, _) = crate::inference::resolve_load_config_from_profile(
        missing_binary,
        candidate.to_str().unwrap(),
        profile,
        Some(8192),
        None,
    );
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "set", "/p", "input="]);
        command
    };
    #[cfg(not(windows))]
    let mut command = Command::new("cat");
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    *manager.active.lock().await = Some(ActiveRuntime {
        model_id: "local-gguf".into(),
        api_key: None,
        identity: Arc::new(()),
        config: previous,
        slots: Some(1),
        shared_context: None,
        port: 12345,
        child,
        _model_file_locks: Vec::new(),
        prompt_counts: PromptCountCache::default(),
        retry_original: None,
        moe_offload: MoeOffload::None,
        moe_requested_cpu_layers: Some(0),
        moe_requested_expert_weight_bytes: Some(0),
        mtp_enabled: false,
        memory_history: RuntimeMemoryHistory::default(),
    });
    let cancel = Arc::new(AtomicBool::new(true));
    assert!(
        matches!(manager.lease_for_agent(next.clone(), 1, &cancel).await,
            Err(error) if error == "__CANCELLED__")
    );
    assert!(manager.active.lock().await.is_some());
    cancel.store(false, Ordering::SeqCst);
    let result = manager.lease_for_agent(next, 1, &cancel).await;
    assert!(matches!(result, Err(error) if error.contains("Could not restore previous model:")));
    assert!(manager.active.lock().await.is_none());
}

#[tokio::test]
async fn compatible_agent_turns_share_runtime_until_both_leases_drop() {
    let manager = LlamaCppManager::new();
    let (config, _) = crate::inference::resolve_load_config_with_profile(
        "missing-llama-server-for-lease-test".into(),
        "test-model.gguf",
        Some(8192),
        None,
    );

    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "set", "/p", "input="]);
        command.creation_flags(0x0800_0000);
        command
    };
    #[cfg(not(windows))]
    let mut command = Command::new("cat");
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    *manager.active.lock().await = Some(ActiveRuntime {
        model_id: "local-gguf".into(),
        api_key: None,
        identity: Arc::new(()),
        config: config.clone(),
        slots: Some(2),
        shared_context: None,
        port: 12345,
        child,
        _model_file_locks: Vec::new(),
        prompt_counts: PromptCountCache::default(),
        retry_original: None,
        moe_offload: MoeOffload::None,
        moe_requested_cpu_layers: Some(0),
        moe_requested_expert_weight_bytes: Some(0),
        mtp_enabled: false,
        memory_history: RuntimeMemoryHistory::default(),
    });

    let cancel = Arc::new(AtomicBool::new(false));
    let first = manager
        .lease_for_agent(config.clone(), 2, &cancel)
        .await
        .unwrap();
    let second = tokio::time::timeout(
        Duration::from_secs(1),
        manager.lease_for_agent(config.clone(), 2, &cancel),
    )
    .await
    .expect("matching config should be admitted beside the first turn")
    .unwrap();
    assert_eq!(first.port, second.port);

    let cancel_waiter = Arc::new(AtomicBool::new(false));
    let mut cancelled_switch = Box::pin(manager.lease_for_agent(config.clone(), 1, &cancel_waiter));
    assert!(futures_util::poll!(cancelled_switch.as_mut()).is_pending());
    cancel_waiter.store(true, Ordering::SeqCst);
    assert!(matches!(cancelled_switch.await, Err(err) if err == "__CANCELLED__"));

    let mut switch = Box::pin(manager.lease_for_agent(config, 1, &cancel));
    assert!(futures_util::poll!(switch.as_mut()).is_pending());
    drop(first);
    assert!(futures_util::poll!(switch.as_mut()).is_pending());
    drop(second);
    let result = tokio::time::timeout(Duration::from_secs(2), switch)
        .await
        .expect("reload should proceed once both leases are released");
    assert!(
        result.is_err(),
        "the replacement model is intentionally missing"
    );
    assert!(
        manager.active.lock().await.is_some(),
        "failed preflight must preserve the active child"
    );
    manager.shutdown().await;
}

#[test]
fn plain_requests_reuse_full_window_agent_runtimes_only() {
    assert!(slots_compatible(None, false, None));
    assert!(slots_compatible(Some(2), false, Some(2)));
    assert!(slots_compatible(Some(1), false, None));
    assert!(slots_compatible(Some(0), false, None));
    assert!(slots_compatible(Some(0), true, None));
    // Fixed slots split the context window between sequences.
    assert!(!slots_compatible(Some(2), false, None));
    // Agent turns still need their own slot configuration.
    assert!(!slots_compatible(None, false, Some(1)));
    assert!(!slots_compatible(Some(1), false, Some(2)));
}

#[tokio::test]
async fn workflow_request_reuses_single_slot_agent_runtime() {
    let manager = LlamaCppManager::new();
    let (config, _) = crate::inference::resolve_load_config_from_profile(
        "missing-llama-server-for-lease-test".into(),
        "test-model.gguf",
        crate::inference::ModelTuningProfile::default(),
        Some(8192),
        None,
    );
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "set", "/p", "input="]);
        command.creation_flags(0x0800_0000);
        command
    };
    #[cfg(not(windows))]
    let mut command = Command::new("cat");
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    *manager.active.lock().await = Some(ActiveRuntime {
        model_id: "local-gguf".into(),
        api_key: None,
        identity: Arc::new(()),
        config: config.clone(),
        slots: Some(1),
        shared_context: None,
        port: 12345,
        child,
        _model_file_locks: Vec::new(),
        prompt_counts: PromptCountCache::default(),
        retry_original: None,
        moe_offload: MoeOffload::None,
        moe_requested_cpu_layers: Some(0),
        moe_requested_expert_weight_bytes: Some(0),
        mtp_enabled: false,
        memory_history: RuntimeMemoryHistory::default(),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let agent = manager
        .lease_for_agent(config.clone(), 1, &cancel)
        .await
        .unwrap();
    // The binary is missing, so a reload would fail: success proves reuse.
    let workflow = tokio::time::timeout(
        Duration::from_secs(1),
        manager.lease_for_request(config, Some(&cancel)),
    )
    .await
    .expect("workflow must share the running agent runtime")
    .unwrap();
    assert_eq!(agent.port, workflow.port);
    drop((agent, workflow));
    manager.shutdown().await;
}

#[test]
fn an_effort_level_the_chat_template_lacks_is_detected_so_it_can_be_dropped() {
    let msg = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh"}}"#;
    let with = json!({"reasoning_effort":"medium","reasoning_budget":4096});
    assert!(rejects_reasoning_effort(400, msg, &with));
    assert!(!rejects_reasoning_effort(500, msg, &with));
    assert!(!rejects_reasoning_effort(
        400,
        msg,
        &json!({"reasoning_budget":4096})
    ));
    assert!(!rejects_reasoning_effort(
        400,
        "context length exceeded",
        &with
    ));
}

#[test]
fn template_specific_levels_are_sent_as_spelled() {
    for (level, budget) in [("xhigh", -1), ("max", -1), ("minimal", 1024)] {
        let mut body = json!({});
        apply_reasoning_options(&mut body, Some(level));
        assert_eq!(body["reasoning_effort"], json!(level));
        assert_eq!(body["reasoning_budget"], json!(budget));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }
}

#[test]
fn reasoning_effort_aliases_and_auto_are_handled() {
    for off in ["off", "none", "None", " disabled ", "false", "0"] {
        let mut body = json!({});
        apply_reasoning_options(&mut body, Some(off));
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false),
            "{off}"
        );
        assert_eq!(body["reasoning_budget"], json!(0), "{off}");
    }
    let mut body = json!({});
    apply_reasoning_options(&mut body, Some("HIGH"));
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    assert_eq!(body["reasoning_effort"], json!("high"));
    for auto in [None, Some(""), Some("auto"), Some("whatever")] {
        let mut body = json!({});
        apply_reasoning_options(&mut body, auto);
        assert!(body.get("chat_template_kwargs").is_none(), "{auto:?}");
    }
}
