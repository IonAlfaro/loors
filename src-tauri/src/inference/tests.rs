use super::*;
use serde_json::json;
use serde_json::Value;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn hybrid_context_budget_accounts_for_fixed_recurrent_state() {
    let gib = 1024 * 1024 * 1024u64;
    let without = host_kv_context_budget(16 * gib, 8 * gib, 32768).unwrap();
    let with = hybrid_host_kv_context_budget(16 * gib, 8 * gib, 32768, gib).unwrap();
    assert!(with < without);
    assert_eq!(with % 256, 0);
    assert_eq!(
        hybrid_host_kv_context_budget(16 * gib, 8 * gib, 32768, 2 * gib),
        Some(0)
    );
    assert_eq!(
        hybrid_host_kv_context_budget(u64::MAX, u64::MAX, 32768, 1),
        None
    );
    assert_eq!(HYBRID_SEQUENCE_RESERVE, 2);
}

#[test]
fn host_kv_budget_reports_insufficient_capacity_without_faking_a_minimum() {
    let gib = 1024 * 1024 * 1024u64;
    assert_eq!(host_kv_context_budget(16 * gib, 12 * gib, 131072), Some(0));
    assert_eq!(host_kv_context_budget(16 * gib, 10 * gib, 131072), Some(0));
    assert_eq!(host_kv_context_budget(16 * gib, gib, 0), None);
    let capacity = host_kv_context_budget(64 * gib, 32 * gib, 131072).unwrap();
    assert_eq!(capacity % 256, 0);
    assert!(capacity > 131072);
    assert!((capacity as u64) * 131072 <= (26 * gib) * 4 / 5);
}

#[test]
fn recursive_tool_schema_validates_objects_arrays_and_combinators() {
    let schema = json!({"type":"object","required":["entries"],"properties":{
        "entries":{"type":"array","minItems":1,"maxItems":2,"items":{
            "type":"object","required":["name","count"],"additionalProperties":false,
            "properties":{"name":{"type":"string","minLength":1,"maxLength":4},
                "count":{"type":"integer","minimum":1,"maximum":10}}
        }}
    }});
    let check = |value: Value| validate_tool_schema(&schema, &value, 0, &mut 100_000);
    assert!(check(json!({"entries":[{"name":"abc","count":2}]})).is_ok());
    for invalid in [
        json!({"entries":[]}),
        json!({"entries":[{"name":"abc"}]}),
        json!({"entries":[{"name":"abc","count":0}]}),
        json!({"entries":[{"name":"abc","count":2,"extra":true}]}),
        json!({"entries":[{"name":"abcdef","count":2}]}),
    ] {
        assert!(check(invalid).is_err());
    }
    let alternatives = json!({"oneOf":[{"type":"integer"},{"type":"number"}]});
    assert!(validate_tool_schema(&alternatives, &json!(1), 0, &mut 100).is_err());
    assert!(validate_tool_schema(&alternatives, &json!(1.5), 0, &mut 100).is_ok());
    assert!(validate_tool_schema(&schema, &json!({}), 0, &mut 0).is_err());
    assert!(validate_tool_schema(&json!(true), &json!(null), 49, &mut 100).is_err());
}

#[test]
fn response_tools_validate_basic_schema_constraints() {
    let offered = vec![
        json!({"type":"function","function":{"name":"read_file","parameters":{
            "type":"object","required":["path"],"additionalProperties":false,
            "properties":{"path":{"type":"string"},"mode":{"enum":["text","binary"]}}
        }}}),
    ];
    let call = |arguments: &str| ToolCall {
        id: "a".into(),
        call_type: "function".into(),
        function: ToolCallFunction {
            name: "read_file".into(),
            arguments: arguments.into(),
        },
    };
    assert!(validate_response_tools(&[call(r#"{"path":"a"}"#)], &offered).is_ok());
    for args in [
        "{}",
        r#"{"path":1}"#,
        r#"{"path":"a","unknown":true}"#,
        r#"{"path":"a","mode":"invalid"}"#,
        "[]",
        "{",
    ] {
        let error = validate_response_tools(&[call(args)], &offered).unwrap_err();
        // The agent recognizes it as the model's to correct, and learns what was wrong.
        assert!(
            matches!(error, ModelError::InvalidToolArguments(_)),
            "{error}"
        );
        assert!(error.to_string().contains("'read_file'"), "{error}");
    }
    let error =
        validate_response_tools(&[call(r#"{"path":"a","mode":"invalid"}"#)], &offered).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(r#"got "invalid", allowed ["text","binary"]"#),
        "{error}"
    );
    assert!(validate_response_tools(
        &[call(r#"{"path":"a"}"#), call(r#"{"path":"b"}"#)],
        &offered
    )
    .is_err());
}

#[test]
fn discovery_architecture_cache_refreshes_after_file_replacement() {
    fn header(architecture: &str) -> Vec<u8> {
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
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model.gguf");
    fs::write(&path, header("llama")).unwrap();
    assert_eq!(gguf_architecture(&path).as_deref(), Some("llama"));
    assert_eq!(gguf_architecture(&path).as_deref(), Some("llama"));
    fs::write(&path, header("clip")).unwrap();
    assert_eq!(gguf_architecture(&path).as_deref(), Some("clip"));
    fs::write(&path, b"invalid").unwrap();
    assert_eq!(gguf_architecture(&path), None);
    fs::write(&path, header("qwen3")).unwrap();
    assert_eq!(gguf_architecture(&path).as_deref(), Some("qwen3"));
    fs::remove_file(&path).unwrap();
    assert_eq!(gguf_architecture(&path), None);
}

#[test]
fn local_api_profiles_keep_provider_and_full_model_id() {
    assert_eq!(
        model_key("cloud::ollama::org/Model"),
        "cloud::ollama::org/Model"
    );
    assert_ne!(
        model_key("cloud::ollama::org/Model"),
        model_key("cloud::lmstudio::org/Model")
    );
    assert_ne!(
        model_key("cloud::lmstudio::org/Model"),
        model_key("cloud::lmstudio::other/Model")
    );
}

#[test]
fn profiles_isolate_revisions_and_share_shards_without_reusing_legacy_entries() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("repo/revision-a/model-00001-of-00002.gguf");
    let second = first.with_file_name("model-00002-of-00002.gguf");
    let other = dir.path().join("repo/revision-b/model-00001-of-00002.gguf");
    assert_eq!(
        model_key(first.to_str().unwrap()),
        model_key(second.to_str().unwrap())
    );
    assert_ne!(
        model_key(first.to_str().unwrap()),
        model_key(other.to_str().unwrap())
    );
    let profiles = dir.path().join("profiles.json");
    fs::write(
        &profiles,
        r#"{"model-00001-of-00002.gguf":{"contextSize":65536}}"#,
    )
    .unwrap();
    assert_eq!(
        load_model_profile_from(&profiles, first.to_str().unwrap()).context_size,
        0
    );
    let profile = ModelTuningProfile {
        context_size: 16384,
        ..Default::default()
    };
    save_model_profile_to(&profiles, first.to_str().unwrap(), &profile).unwrap();
    assert_eq!(
        load_model_profile_from(&profiles, second.to_str().unwrap()).context_size,
        16384
    );
    assert_eq!(
        load_model_profile_from(&profiles, other.to_str().unwrap()).context_size,
        0
    );
    assert!(fs::read_to_string(&profiles)
        .unwrap()
        .contains("\"model-00001-of-00002.gguf\""));
}

#[test]
fn profile_writes_respect_lock_and_preserve_existing_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    let profile = ModelTuningProfile {
        context_size: 4096,
        ..Default::default()
    };
    save_model_profile_to(&path, "first.gguf", &profile).unwrap();
    let original = fs::read(&path).unwrap();
    let lock = lock_model_profiles(&path).unwrap();
    assert!(save_model_profile_to(&path, "second.gguf", &profile).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    drop(lock);
    save_model_profile_to(&path, "second.gguf", &profile).unwrap();
    assert_eq!(
        load_model_profile_from(&path, "first.gguf").context_size,
        4096
    );
    assert_eq!(
        load_model_profile_from(&path, "second.gguf").context_size,
        4096
    );
}

#[test]
fn invalid_profiles_are_not_silently_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    fs::write(&path, b"invalid json").unwrap();
    assert!(save_model_profile_to(&path, "model.gguf", &ModelTuningProfile::default()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"invalid json");
}

#[test]
fn legacy_model_profiles_default_to_automatic_agent_context() {
    let profile: ModelTuningProfile = serde_json::from_str(r#"{"contextSize":32768}"#).unwrap();
    assert_eq!(profile.agent_parallelism, 0);
}

#[test]
fn saves_and_loads_model_tuning_profile_forcing_flash_attn_for_kv_quant() {
    let tmp = std::env::temp_dir().join(format!(
        "loors-prof-test-{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let prof = ModelTuningProfile {
        context_size: 131072,
        agent_parallelism: 1,
        cache_type_k: "q8_0".to_string(),
        cache_type_v: "q4_0".to_string(),
        flash_attn: false,
        batch_size: 4096,
        ..Default::default()
    };

    save_model_profile_to(&tmp, "C:\\models\\Inkling-2-Mini-UD-Q4_K_XL.gguf", &prof).unwrap();
    let loaded = load_model_profile_from(&tmp, "C:\\models\\Inkling-2-Mini-UD-Q4_K_XL.gguf");
    assert_eq!(
        load_model_profile_from(&tmp, "D:\\other\\Inkling-2-Mini-UD-Q4_K_XL.gguf").context_size,
        0
    );
    assert_eq!(loaded.context_size, 131072);
    assert_eq!(loaded.agent_parallelism, 1);
    assert_eq!(loaded.cache_type_k, "q8_0");
    assert_eq!(loaded.cache_type_v, "q4_0");
    assert!(loaded.flash_attn);
    assert_eq!(loaded.batch_size, 4096);

    let _ = fs::remove_file(&tmp);
}

#[test]
fn inference_cost_estimator_and_usage_snapshot_track_deltas() {
    assert_eq!(estimate_cost_microusd("local", 10_000, 5_000), 0);
    assert_eq!(
        estimate_cost_microusd("gpt-4o-mini", 1_000_000, 1_000_000),
        750_000
    );
    assert_eq!(
        estimate_cost_microusd("claude-3-7-sonnet", 1_000_000, 0),
        3_000_000
    );
    assert_eq!(
        estimate_cost_microusd("unknown-selfhosted-model", 100_000, 100_000),
        0
    );

    let before = inference_usage_snapshot();
    record_inference_usage("gpt-4o-mini", 10_000, 2_000);
    let after = inference_usage_snapshot();
    let diff = after.delta(before);
    assert!(diff.calls >= 1);
    assert!(diff.prompt_tokens >= 10_000);
    assert!(diff.completion_tokens >= 2_000);
    assert!(diff.estimated_cost_microusd >= 2_700);
}
