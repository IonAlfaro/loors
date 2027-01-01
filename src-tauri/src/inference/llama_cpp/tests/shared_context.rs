//! Memory readings, the shared context and streamed answers.

use super::*;
use crate::inference::llama_cpp::model_identity::{
    prompt_count_key, prompt_template_inputs, MAX_PROMPT_COUNTS, MAX_TOKENIZER_JSON_BYTES,
};
use crate::inference::llama_cpp::request_options::{
    apply_reasoning_options, rejects_reasoning_effort, required_context_permits,
    reserve_shared_context,
};
use crate::inference::llama_cpp::streaming::{take_sse_piece, MAX_SSE_LINE_BYTES};
use serde_json::{json, Value};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::process::Command;

#[test]
pub(super) fn observed_memory_peaks_are_independent_and_preserve_known_values() {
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
pub(super) fn macos_footprint_handles_invalid_pid() {
    assert!(crate::hardware::macos_process_footprint(u32::MAX).is_none());
    assert!(crate::hardware::macos_process_footprint(0).is_none());
    #[cfg(target_os = "macos")]
    assert!(
        crate::hardware::macos_process_footprint(std::process::id()).is_some_and(|bytes| bytes > 0)
    );
}

#[test]
pub(super) fn process_memory_sampling_handles_missing_pid() {
    assert!(sample_process_memory(u32::MAX).is_none());
    if let Some((resident, _)) = sample_process_memory(std::process::id()) {
        assert!(resident > 0);
    }
}

#[test]
pub(super) fn prompt_count_cache_is_bounded_and_keys_include_template_options() {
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
pub(super) fn shared_context_rejects_prompts_without_generation_space() {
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
pub(super) async fn shared_context_admits_small_requests_and_queues_full_window_requests() {
    let budget = Arc::new(Semaphore::new(32));
    let first = reserve_shared_context(budget.clone(), 32, Some(5), Some(3))
        .await
        .unwrap();
    let mut second = std::pin::pin!(reserve_shared_context(budget.clone(), 32, Some(6), Some(3)));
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
pub(super) fn sse_preserves_utf8_across_chunk_boundaries() {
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
pub(super) fn live_sse_framing_rejects_invalid_utf8_and_oversized_lines() {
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
pub(super) async fn runtime_monitor_reaps_exited_child_and_releases_state() {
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
        buffers: Default::default(),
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
pub(super) async fn failed_implicit_switch_reports_failed_rollback_without_serving_wrong_model() {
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
        buffers: Default::default(),
    });
    let cancel = Arc::new(AtomicBool::new(true));
    assert!(
        matches!(manager.lease_for_agent(next.clone(), 1, &cancel).await,
            Err(error) if error == ModelError::Cancelled)
    );
    assert!(manager.active.lock().await.is_some());
    cancel.store(false, Ordering::SeqCst);
    let result = manager.lease_for_agent(next, 1, &cancel).await;
    assert!(
        matches!(result, Err(error) if error.to_string().contains("Could not restore previous model:"))
    );
    assert!(manager.active.lock().await.is_none());
}

#[tokio::test]
pub(super) async fn compatible_agent_turns_share_runtime_until_both_leases_drop() {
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
        buffers: Default::default(),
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
    assert!(matches!(cancelled_switch.await, Err(err) if err == ModelError::Cancelled));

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
pub(super) fn plain_requests_reuse_full_window_agent_runtimes_only() {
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
pub(super) async fn workflow_request_reuses_single_slot_agent_runtime() {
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
        buffers: Default::default(),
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
pub(super) fn an_effort_level_the_chat_template_lacks_is_detected_so_it_can_be_dropped() {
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
pub(super) fn template_specific_levels_are_sent_as_spelled() {
    for (level, budget) in [("xhigh", -1), ("max", -1), ("minimal", 1024)] {
        let mut body = json!({});
        apply_reasoning_options(&mut body, Some(level));
        assert_eq!(body["reasoning_effort"], json!(level));
        assert_eq!(body["reasoning_budget"], json!(budget));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    }
}

#[test]
pub(super) fn reasoning_effort_aliases_and_auto_are_handled() {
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
