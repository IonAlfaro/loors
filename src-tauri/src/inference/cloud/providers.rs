//! The configured providers and their file.

use super::credentials::{
    keyring_reference_parts, native_references, provider_credential_binding,
    remove_native_credential, NativeCredentialTransaction,
};
use super::stream::{expand_env_key, fetch_provider_models, is_secure_ref};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CloudProviderConfig {
    pub id: String,
    pub name: String,
    /// "openai_compat" | "anthropic"
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    /// Whether the API key is a reference to a secure store (env, keyring, etc.)
    #[serde(default)]
    pub api_key_is_ref: bool,
    /// Credential store identifier (e.g. "env:MY_API_KEY", "keyring:openai")
    #[serde(default)]
    pub api_key_store: String,
    pub models: Vec<String>,
    pub enabled: bool,
}

impl std::fmt::Debug for CloudProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudProviderConfig")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("enabled", &self.enabled)
            .field("api_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// Provider kind of the ChatGPT plan (Sign in with ChatGPT).
pub const CHATGPT_PLAN_KIND: &str = "chatgpt_plan";

pub fn default_providers() -> Vec<CloudProviderConfig> {
    vec![
        CloudProviderConfig {
            id: "openai".to_string(),
            name: "OpenAI / ChatGPT".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        // Paid with the user's ChatGPT plan through Sign in with ChatGPT: no API key.
        CloudProviderConfig {
            id: "chatgpt".to_string(),
            name: "ChatGPT (your plan)".to_string(),
            kind: CHATGPT_PLAN_KIND.to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "anthropic".to_string(),
            name: "Anthropic / Claude".to_string(),
            kind: "anthropic".to_string(),
            base_url: "https://api.anthropic.com".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "gemini".to_string(),
            name: "Google Gemini".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "github".to_string(),
            name: "GitHub Models / Copilot".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://models.inference.ai.azure.com".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "openrouter".to_string(),
            name: "OpenRouter".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://opencode.ai/zen/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "deepseek".to_string(),
            name: "DeepSeek".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "qwen".to_string(),
            name: "Qwen (Alibaba Cloud)".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "mistral".to_string(),
            name: "Mistral AI".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.mistral.ai/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "xai".to_string(),
            name: "xAI / Grok".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.x.ai/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "groq".to_string(),
            name: "Groq".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.groq.com/openai/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "moonshot".to_string(),
            name: "Moonshot AI / Kimi".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.moonshot.ai/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "zai".to_string(),
            name: "Z.ai / GLM".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.z.ai/api/paas/v4".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "together".to_string(),
            name: "Together AI".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.together.xyz/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "fireworks".to_string(),
            name: "Fireworks AI".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.fireworks.ai/inference/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "cerebras".to_string(),
            name: "Cerebras".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://api.cerebras.ai/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "lmstudio".to_string(),
            name: "LM Studio".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "http://127.0.0.1:1234/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "ollama".to_string(),
            name: "Ollama".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            api_key: String::new(),
            api_key_is_ref: false,
            api_key_store: String::new(),
            models: Vec::new(),
            enabled: false,
        },
    ]
}

pub(super) fn providers_config_path() -> PathBuf {
    crate::paths::loors_data_dir().join("providers.json")
}

pub(super) static PROVIDER_CONFIG_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn load_cloud_providers() -> Vec<CloudProviderConfig> {
    let path = providers_config_path();
    // Retry transient native-store failures, but avoid repeated prompts
    // and expensive credential operations on every inference request.
    static LAST_ATTEMPT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if let Ok(mut last) = LAST_ATTEMPT.try_lock() {
        if last.is_none_or(|attempt| attempt.elapsed() >= Duration::from_secs(60)) {
            if let Ok(_guard) = PROVIDER_CONFIG_WRITE_LOCK.lock() {
                if let Ok(raw) = read_provider_config(&path) {
                    if let Ok(providers) = serde_json::from_str::<Vec<CloudProviderConfig>>(&raw) {
                        if providers.iter().any(|p| !p.api_key.is_empty())
                            && save_cloud_providers_unlocked(&path, &providers).is_err()
                        {
                            log::warn!("Credential migration could not complete; existing configuration preserved. Check the system credential store.");
                        }
                    }
                }
                *last = Some(std::time::Instant::now());
            }
        }
    }
    load_cloud_providers_from(&path)
}

pub(super) const MAX_PROVIDER_CONFIG_BYTES: usize = 1024 * 1024;

pub(super) fn read_provider_config(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_PROVIDER_CONFIG_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid provider configuration file",
        ));
    }
    let mut raw = String::new();
    fs::File::open(path)?
        .take(MAX_PROVIDER_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut raw)?;
    if raw.len() > MAX_PROVIDER_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Provider configuration too large",
        ));
    }
    Ok(raw)
}

pub fn load_cloud_providers_from(path: &Path) -> Vec<CloudProviderConfig> {
    if let Ok(raw) = read_provider_config(path) {
        if let Ok(mut list) = serde_json::from_str::<Vec<CloudProviderConfig>>(&raw) {
            if !list.is_empty() {
                for p in &mut list {
                    if p.id == "ollama" && p.name.contains("LM Studio") {
                        p.name = "Ollama".to_string();
                    }
                    if p.id == "openrouter" && p.name == "OpenRouter / OpenCode" {
                        p.name = "OpenRouter".to_string();
                    }
                }
                // Add any built-in provider a saved list predates, next to the
                // built-in that precedes it so the default order is kept.
                let mut cursor = 0;
                for default in default_providers() {
                    match list.iter().position(|p| p.id == default.id) {
                        Some(found) => cursor = found + 1,
                        None => {
                            let at = cursor.min(list.len());
                            list.insert(at, default);
                            cursor = at + 1;
                        }
                    }
                }
                return list;
            }
        }
    }
    default_providers()
}

pub(crate) const RETAINED_API_KEY: &str = "__LOORS_SECRET_REDACTED__";

// Expose only a presence marker, never the secret or the credential identifier.
pub fn public_cloud_providers() -> Vec<CloudProviderConfig> {
    let mut providers = load_cloud_providers();
    for p in &mut providers {
        if !p.api_key.is_empty() || !p.api_key_store.is_empty() {
            p.api_key = RETAINED_API_KEY.into();
        }
        p.api_key_store.clear();
    }
    providers
}

pub(super) fn restore_public_provider(
    p: &mut CloudProviderConfig,
    previous: &[CloudProviderConfig],
) -> Result<(), String> {
    if p.api_key == RETAINED_API_KEY {
        let old = previous
            .iter()
            .find(|old| old.id == p.id)
            .ok_or("No saved credential for this provider")?;
        if p.base_url != old.base_url || p.kind != old.kind {
            return Err("Enter a new API key after changing the provider URL or API type".into());
        }
        p.api_key = old.api_key.clone();
        p.api_key_is_ref = old.api_key_is_ref;
        p.api_key_store = old.api_key_store.clone();
    } else {
        // A new key or an explicitly empty field replaces the previous key.
        // Never accept a credential-store reference identifier from the UI.
        p.api_key_is_ref = false;
        p.api_key_store.clear();
        if p.api_key.starts_with("keyring:") {
            return Err("Enter an API key, not an internal credential reference".into());
        }
    }
    Ok(())
}

pub fn save_public_cloud_providers(providers: &[CloudProviderConfig]) -> Result<(), String> {
    let _ = load_cloud_providers();
    let _guard = PROVIDER_CONFIG_WRITE_LOCK
        .lock()
        .map_err(|_| "Provider configuration lock unavailable")?;
    let path = providers_config_path();
    let previous = load_cloud_providers_from(&path);
    let mut restored = providers.to_vec();
    let mut ids = std::collections::HashSet::new();
    for p in &mut restored {
        if !ids.insert(p.id.clone()) {
            return Err("Duplicate provider identifier".into());
        }
        restore_public_provider(p, &previous)?;
    }
    save_cloud_providers_unlocked(&path, &restored)
}

pub async fn fetch_public_provider_models(
    mut provider: CloudProviderConfig,
) -> Result<Vec<String>, String> {
    let previous = tokio::task::spawn_blocking(load_cloud_providers)
        .await
        .map_err(|_| "Cannot load provider credentials")?;
    restore_public_provider(&mut provider, &previous)?;
    fetch_provider_models(&provider).await
}

#[cfg(test)]
pub(super) fn save_cloud_providers_to(
    path: &Path,
    providers: &[CloudProviderConfig],
) -> Result<(), String> {
    let _guard = PROVIDER_CONFIG_WRITE_LOCK
        .lock()
        .map_err(|_| "Provider configuration lock unavailable")?;
    save_cloud_providers_unlocked(path, providers)
}

pub(super) fn save_cloud_providers_unlocked(
    path: &Path,
    providers: &[CloudProviderConfig],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create the providers folder: {e}"))?;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err("Provider configuration must be a regular file".into())
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    crate::safe_write::keep_if_damaged::<Vec<CloudProviderConfig>>(
        path,
        MAX_PROVIDER_CONFIG_BYTES as u64,
    )
    .map_err(|e| format!("The damaged provider configuration could not be kept: {e}"))?;
    let old_references = read_provider_config(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<CloudProviderConfig>>(&raw).ok())
        .map(|old| native_references(&old))
        .unwrap_or_default();
    let mut transaction = NativeCredentialTransaction::default();
    // Never persist a literal secret alongside an explicit secure reference.
    let mut sanitized = providers.to_vec();
    for provider in &mut sanitized {
        if provider.api_key_store.starts_with("keyring:") {
            let (binding, _) = keyring_reference_parts(&provider.api_key_store)
                .ok_or("Invalid native credential reference")?;
            if binding != provider_credential_binding(provider) {
                return Err("Provider endpoint changed; re-enter the API key".into());
            }
            if provider.api_key.is_empty() {
                provider.api_key_is_ref = true;
                continue;
            }
            // New literal key gets a new identifier; the old configuration
            // remains usable if writing the replacement JSON fails.
            provider.api_key_store = transaction.store(provider, &provider.api_key)?;
            provider.api_key_is_ref = true;
            provider.api_key.clear();
            continue;
        }
        if !provider.api_key.is_empty()
            && !provider.api_key_is_ref
            && !is_secure_ref(&provider.api_key, true)
        {
            provider.api_key_store = transaction.store(provider, &provider.api_key)?;
            provider.api_key_is_ref = true;
            provider.api_key.clear();
            continue;
        }
        if provider.api_key_is_ref && !is_secure_ref(&provider.api_key_store, true) {
            return Err("Invalid credential reference; refusing plaintext persistence".into());
        }
        if provider.api_key_is_ref && is_secure_ref(&provider.api_key_store, true) {
            if expand_env_key(&provider.api_key_store).is_empty()
                && !provider.api_key.is_empty()
                && !is_secure_ref(&provider.api_key, true)
            {
                return Err(
                    "Secure credential reference is unavailable; refusing to discard existing key"
                        .into(),
                );
            }
            provider.api_key.clear();
        } else if is_secure_ref(&provider.api_key, true) {
            provider.api_key_store = std::mem::take(&mut provider.api_key);
            provider.api_key_is_ref = true;
        }
        // Invariant: the config contains references only, never literal keys.
        if !provider.api_key.is_empty() {
            return Err("Refusing to persist a plaintext API key".into());
        }
    }
    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Could not serialize the providers: {e}"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    if json.len() > MAX_PROVIDER_CONFIG_BYTES {
        return Err("Provider configuration too large".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    temp.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.to_string())?;
    transaction.commit();
    // Configuration is committed. Cleanup failure must not report the save
    // itself as failed, or the UI may retry with now-invalid retained markers.
    let active = native_references(&sanitized);
    // Keep this cleanup confined to the actual application configuration.
    if path == providers_config_path() {
        for obsolete in old_references.difference(&active) {
            if remove_native_credential(obsolete).is_err() {
                log::warn!("Obsolete credential could not be removed from the system store");
            }
        }
    }
    Ok(())
}
