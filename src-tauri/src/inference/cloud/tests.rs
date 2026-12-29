#[test]
fn saved_lists_gain_missing_builtins_in_default_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let mut saved = default_providers();
    saved.retain(|p| ["openai", "anthropic", "ollama"].contains(&p.id.as_str()));
    saved.push(CloudProviderConfig {
        id: "custom-1".into(),
        name: "Mine".into(),
        ..saved[0].clone()
    });
    std::fs::write(&path, serde_json::to_string(&saved).unwrap()).unwrap();
    let ids: Vec<String> = load_cloud_providers_from(&path)
        .into_iter()
        .map(|p| p.id)
        .collect();
    let defaults: Vec<String> = default_providers().into_iter().map(|p| p.id).collect();
    assert_eq!(&ids[..defaults.len()], &defaults[..]);
    assert_eq!(ids.last().map(String::as_str), Some("custom-1"));
}

#[test]
fn image_generation_skips_chat_only_builtins() {
    let configured = |id: &str| {
        let mut p = default_providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        p.enabled = true;
        p.api_key_is_ref = true;
        p
    };
    // A chat-only built-in listed first must not receive the image prompt.
    let picked = pick_image_provider(vec![
        configured("deepseek"),
        configured("groq"),
        configured("xai"),
    ]);
    assert_eq!(picked.map(|p| p.id), Some("xai".to_string()));
    assert!(pick_image_provider(vec![configured("anthropic"), configured("openrouter")]).is_none());

    // The user's own endpoints stay eligible.
    let mut custom = configured("openai");
    custom.id = "custom-1".into();
    custom.base_url = "https://images.example.com/v1".into();
    assert_eq!(
        pick_image_provider(vec![configured("mistral"), custom]).map(|p| p.id),
        Some("custom-1".to_string())
    );

    // Local servers need no key; disabled providers are never used.
    let mut local = configured("lmstudio");
    local.api_key_is_ref = false;
    assert_eq!(
        pick_image_provider(vec![local]).map(|p| p.id),
        Some("lmstudio".to_string())
    );
    let mut off = configured("openai");
    off.enabled = false;
    assert!(pick_image_provider(vec![off]).is_none());
}

use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn local_api_context_uses_override_then_profile_then_default() {
    assert!(is_local_api_model("cloud::ollama::qwen2.5-coder:14b"));
    assert!(is_local_api_model("cloud::lmstudio::org/model"));
    assert!(!is_local_api_model("cloud::openrouter::org/model"));
    assert_eq!(local_api_context(Some(4096), 16384), 4096);
    assert_eq!(local_api_context(Some(0), 16384), 16384);
    assert_eq!(local_api_context(None, 0), DEFAULT_LOCAL_API_CONTEXT);
}

#[test]
fn parses_cloud_model_uris() {
    assert!(is_cloud_model("cloud::openai::gpt-4o"));
    assert!(!is_cloud_model("C:\\models\\qwen.gguf"));
    assert_eq!(
        parse_cloud_model("cloud::anthropic::claude-sonnet-4-5"),
        Some(("anthropic".to_string(), "claude-sonnet-4-5".to_string()))
    );
    assert_eq!(
        parse_cloud_model("cloud::ollama::qwen2.5-coder:14b"),
        Some(("ollama".to_string(), "qwen2.5-coder:14b".to_string()))
    );
    assert_eq!(parse_cloud_model("cloud::openai"), None);
}

#[test]
fn saves_and_loads_cloud_providers() {
    let tmp = std::env::temp_dir().join(format!(
        "loors-cloud-test-{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut list = default_providers();
    list[0].enabled = true;
    list[0].api_key = "${OPENAI_API_KEY}".to_string();
    save_cloud_providers_to(&tmp, &list).unwrap();
    let loaded = load_cloud_providers_from(&tmp);
    assert_eq!(loaded.len(), list.len());
    assert!(loaded[0].enabled);
    // Environment references are persisted as references, never as keys.
    assert_eq!(loaded[0].api_key, "");
    assert!(loaded[0].api_key_is_ref);
    assert_eq!(loaded[0].api_key_store, "${OPENAI_API_KEY}");
    let raw = fs::read_to_string(&tmp).unwrap();
    assert!(
        !raw.contains("keyring:"),
        "env references must not be copied into the native store"
    );
    let _ = fs::remove_file(&tmp);
}

#[test]
fn saving_over_a_damaged_file_keeps_a_copy_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let damaged = r#"[{"id":"mine","name":"#;
    std::fs::write(&path, damaged).unwrap();
    save_cloud_providers_to(&path, &[]).unwrap();
    let copy = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|found| *found != path)
        .unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), damaged);
}
