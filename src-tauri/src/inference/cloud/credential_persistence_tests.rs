//! Provider keys stay in the system's store and never fall back to plain text.

use super::*;
#[cfg(windows)]
#[test]
fn windows_credential_manager_rejects_invalid_references_and_oversized_blobs() {
    let provider = default_providers().remove(0);
    let reference = format!(
        "keyring:loors-v1:{}:{}",
        provider_credential_binding(&provider),
        "a".repeat(32)
    );
    assert!(windows_credential_manager("keyring:invalid", None).is_err());
    assert!(windows_credential_manager(&reference, Some(&"x".repeat(4096))).is_err());
}

#[test]
fn public_credential_marker_preserves_key_only_for_same_endpoint() {
    let mut old = default_providers().remove(0);
    old.api_key = "example-existing-key".into();
    let mut edited = old.clone();
    edited.api_key = RETAINED_API_KEY.into();
    edited.base_url = "https://different.example/v1".into();
    assert!(restore_public_provider(&mut edited, &[old.clone()]).is_err());
    edited.base_url = old.base_url.clone();
    restore_public_provider(&mut edited, &[old.clone()]).unwrap();
    assert_eq!(edited.api_key, old.api_key);
    edited.api_key.clear();
    restore_public_provider(&mut edited, &[old]).unwrap();
    assert!(edited.api_key_store.is_empty());
    assert!(!edited.api_key_is_ref);
}

#[test]
fn native_reference_cleanup_only_considers_matching_provider_bindings() {
    let mut provider = default_providers().remove(0);
    let reference = format!(
        "keyring:loors-v1:{}:{}",
        provider_credential_binding(&provider),
        "a".repeat(32)
    );
    provider.api_key_store = reference.clone();
    let old = native_references(&[provider.clone()]);
    assert!(old.contains(&reference));
    let current = native_references(&[provider.clone(), provider.clone()]);
    assert_eq!(old.difference(&current).count(), 0);
    provider.base_url = "https://different.example/v1".into();
    assert!(native_references(&[provider]).is_empty());
    assert_eq!(old.difference(&native_references(&[])).count(), 1);
}

#[test]
fn invalid_reference_never_falls_back_to_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    fs::write(&path, "original").unwrap();
    let mut provider = default_providers().remove(0);
    provider.api_key = "not-for-disk".into();
    provider.api_key_is_ref = true;
    provider.api_key_store = "invalid-store".into();
    assert!(save_cloud_providers_to(&path, &[provider]).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
}

#[test]
fn native_reference_is_bound_to_provider_endpoint() {
    let mut provider = default_providers().remove(0);
    let reference = format!(
        "keyring:loors-v1:{}:{}",
        provider_credential_binding(&provider),
        "a".repeat(32)
    );
    assert!(keyring_reference_parts(&reference).is_some());
    provider.api_key_is_ref = true;
    provider.api_key_store = reference;
    provider.base_url = "https://different.example/v1".into();
    assert!(resolve_provider_api_key(&provider).is_err());
    assert!(keyring_reference_parts("keyring:openai").is_none());
    assert!(!valid_native_secret("key\nother"));
}

#[test]
fn unavailable_reference_does_not_overwrite_existing_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    fs::write(&path, "original").unwrap();
    let mut provider = default_providers().remove(0);
    provider.api_key = "existing-secret".into();
    provider.api_key_is_ref = true;
    provider.api_key_store = "env:LOORS_TEST_NONEXISTENT_CREDENTIAL_8F34A".into();
    assert!(save_cloud_providers_to(&path, &[provider]).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
}
#[test]
fn reference_only_configuration_does_not_persist_secret() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let mut provider = default_providers().remove(0);
    provider.api_key_is_ref = true;
    provider.api_key_store = "env:LOORS_TEST_REFERENCE".into();
    save_cloud_providers_to(&path, &[provider]).unwrap();
    let raw = fs::read_to_string(&path).unwrap();
    assert!(raw.contains("env:LOORS_TEST_REFERENCE"));
    let saved: Vec<CloudProviderConfig> = serde_json::from_str(&raw).unwrap();
    assert!(saved[0].api_key.is_empty());
}
