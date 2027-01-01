//! Load options chosen for a machine and a model, and the generation watchdog.

use super::*;
use crate::inference::llama_cpp::load_plan::{
    gpu_args_for_placement, gpu_layer_args, memory_retry_config, moe_offload_args, mtp_eligible,
    parse_runtime_capabilities, profile_fit_margin_mb, with_fit_margin, RuntimeCapabilities,
};
use crate::inference::llama_cpp::local_api::build_local_client;
use crate::inference::llama_cpp::streaming::{
    append_sse_piece, count_generated_bytes, finalize_tool_calls, GenerationWatchdog,
    IdleRuntimeWatchdog, ToolCallParts, GENERATION_IDLE_TIMEOUT, MAX_GENERATED_BYTES,
    MAX_SSE_LINE_BYTES,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
pub(super) fn memory_retry_only_reduces_default_microbatch_in_auto_gpu_mode() {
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
    manual.gpu_layers = super::super::super::GPU_LAYERS_AUTO;
    manual.ubatch_size = 256;
    assert!(memory_retry_config(&manual, true).is_none());
}

#[test]
pub(super) fn gpu_layer_modes_preserve_explicit_settings_and_legacy_compatibility() {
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
pub(super) fn a_margin_in_the_profile_overrides_the_automatic_one() {
    assert_eq!(profile_fit_margin_mb(Some(3840), 0), Some(3840));
    assert_eq!(profile_fit_margin_mb(None, 0), None);
    assert_eq!(profile_fit_margin_mb(Some(3840), 8192), Some(8192));
    assert_eq!(profile_fit_margin_mb(None, 6144), Some(6144));
}

#[test]
pub(super) fn shared_memory_gpus_keep_a_margin_for_the_desktop() {
    let caps = parse_runtime_capabilities(
        "-ngl, --n-gpu-layers N  exact number, 'auto', or 'all'\n-fit, --fit [on|off]\n-fitt, --fit-target MiB0,MiB1",
    );
    assert!(caps.fit_target);
    let auto = gpu_layer_args(-2, &caps).unwrap();
    assert_eq!(
        with_fit_margin(auto.clone(), &caps, Some(3840)),
        vec![
            "--n-gpu-layers",
            "auto",
            "--fit",
            "on",
            "--fit-target",
            "3840"
        ]
    );
    assert_eq!(with_fit_margin(auto.clone(), &caps, None), auto);
    let explicit = gpu_layer_args(24, &caps).unwrap();
    assert_eq!(
        with_fit_margin(explicit.clone(), &caps, Some(3840)),
        explicit
    );
    let old = parse_runtime_capabilities("--n-gpu-layers N\n-fit, --fit [on|off]");
    let auto = gpu_layer_args(-2, &old).unwrap();
    assert_eq!(with_fit_margin(auto.clone(), &old, Some(3840)), auto);
}

#[test]
pub(super) fn runtime_capabilities_handle_wrapped_help_and_ignore_unrelated_options() {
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
pub(super) fn mtp_eligibility_rejects_unsupported_model_and_parallel_modes() {
    let caps = parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]");
    let mut model = super::super::super::gguf_metadata::GgufMetadata {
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
pub(super) fn moe_offload_arguments_require_valid_metadata_and_runtime_support() {
    let caps = parse_runtime_capabilities("--cpu-moe\n--n-cpu-moe N");
    let mut model = super::super::super::gguf_metadata::GgufMetadata {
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
pub(super) fn moe_capabilities_distinguish_full_and_partial_offload() {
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
pub(super) fn mtp_capability_requires_explicit_spec_type_mode() {
    assert!(parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]").mtp);
    assert!(parse_runtime_capabilities("--spec-type TYPE\n    none, draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type TYPE [none,draft]\n--other draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type-other draft-mtp").mtp);
    assert!(!parse_runtime_capabilities("--spec-type TYPE [draft-mtp-other]").mtp);
    assert!(!parse_runtime_capabilities("").mtp);
}

#[test]
pub(super) fn generation_watchdog_requires_semantic_progress_before_deadline() {
    let start = tokio::time::Instant::now();
    let mut watchdog = GenerationWatchdog::new(start);
    assert!(watchdog.check(start + Duration::from_secs(299)).is_ok());
    assert!(watchdog.check(start + GENERATION_IDLE_TIMEOUT).is_err());
    watchdog.progress(start + Duration::from_secs(200));
    assert!(watchdog.check(start + Duration::from_secs(301)).is_ok());
    assert!(watchdog.check(start + Duration::from_secs(500)).is_err());
}

#[tokio::test]
pub(super) async fn generation_watchdog_interrupts_pending_reads_and_respects_cancel() {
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
        ModelError::Cancelled
    );
}

#[tokio::test]
pub(super) async fn idle_watchdog_requires_consecutive_failures_and_resets_when_busy() {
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
pub(super) fn startup_memory_diagnostics_survive_tail_eviction() {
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
pub(super) fn tool_calls_require_offered_functions_complete_json_and_unique_ids() {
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
pub(super) fn unadvertised_tool_is_rejected_with_safe_recovery_identifier() {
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
    assert_eq!(error, ModelError::UnofferedTool(Some("mcp__news".into())));
}

#[test]
pub(super) fn sse_limits_reject_oversized_lines_and_aggregate_output() {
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
pub(super) async fn local_http_client_does_not_follow_redirects() {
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
pub(super) fn stderr_buffer_limits_unterminated_lines_and_retains_recent_errors() {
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
pub(super) fn progress_gate_closes_even_on_drop() {
    let gate = LoadProgressGate::new();
    let observer = gate.0.clone();
    assert!(*observer.lock().unwrap());
    drop(gate);
    assert!(!*observer.lock().unwrap());
}

#[tokio::test]
pub(super) async fn cancellation_while_waiting_for_admission_does_not_acquire_lock() {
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
pub(super) fn extra_args_allow_only_validated_tuning() {
    assert_eq!(
        validated_extra_args("--rope-scaling=linear --rope-scale 2").unwrap(),
        vec!["--rope-scaling", "linear", "--rope-scale", "2"]
    );
    assert_eq!(
        validated_extra_args("--no-host --yarn-ext-factor -1").unwrap(),
        ["--no-host", "--yarn-ext-factor", "-1"]
    );
    assert!(validated_extra_args("--no-host=1").is_err());
    assert!(validated_extra_args("--no-host --no-host").is_err());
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

pub(super) fn gguf_architecture_header(architecture: &str) -> Vec<u8> {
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
pub(super) fn model_preflight_rejects_incomplete_shards_and_missing_projectors() {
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
