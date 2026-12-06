use crate::inference::{ChatMessage, ChatRequest, ChatResponse, ToolCall, ToolCallFunction};
use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_CLOUD_SSE_LINE: usize = 2 * 1024 * 1024;
const MAX_CLOUD_OUTPUT: usize = 32 * 1024 * 1024;
const MAX_CLOUD_TOOL_CALLS: usize = 64;

async fn cloud_wait<T>(
    future: impl std::future::Future<Output = T>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, String> {
    if let Some(flag) = cancel {
        let cancelled = async {
            while !flag.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            biased;
            _ = cancelled => Err("__CANCELLED__".into()),
            output = future => Ok(output),
        }
    } else {
        Ok(future.await)
    }
}

fn append_cloud_sse(buffer: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_CLOUD_SSE_LINE.saturating_sub(buffer.len()) {
        return Err("Cloud SSE line exceeds 2 MiB".into());
    }
    buffer.extend_from_slice(bytes);
    Ok(())
}

fn charge_cloud_output(total: &mut usize, bytes: usize) -> Result<(), String> {
    if bytes > MAX_CLOUD_OUTPUT.saturating_sub(*total) {
        return Err("Cloud generated output exceeds 32 MiB".into());
    }
    *total += bytes;
    Ok(())
}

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

fn providers_config_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom).join("providers.json");
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("providers.json")
}

static PROVIDER_CONFIG_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
                            eprintln!("Loors: credential migration could not complete; existing configuration preserved. Check the system credential store.");
                        }
                    }
                }
                *last = Some(std::time::Instant::now());
            }
        }
    }
    load_cloud_providers_from(&path)
}

const MAX_PROVIDER_CONFIG_BYTES: usize = 1024 * 1024;

fn read_provider_config(path: &Path) -> std::io::Result<String> {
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

fn restore_public_provider(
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

// Bind credentials to a specific provider and endpoint. Reusing a keyring
// reference after a URL change must never send the stored key to the new host.
fn provider_credential_binding(provider: &CloudProviderConfig) -> String {
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_vec(&(&provider.id, &provider.kind, &provider.base_url))
        .expect("serializing string tuple");
    hex::encode(Sha256::digest(identity))
}

pub(crate) fn keyring_reference_parts(reference: &str) -> Option<(&str, &str)> {
    let rest = reference.strip_prefix("keyring:loors-v1:")?;
    let (binding, nonce) = rest.split_once(':')?;
    if binding.len() == 64
        && nonce.len() == 32
        && binding
            .bytes()
            .chain(nonce.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        Some((binding, nonce))
    } else {
        None
    }
}

// Credential storage is mandatory for literal keys on every desktop platform.
// No environment variable can opt out of secure persistence.
#[cfg(target_os = "macos")]
fn macos_keychain(reference: &str, secret: Option<&str>) -> Result<String, String> {
    use crate::native_credentials::macos;
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    let account = format!("{binding}/{nonce}");
    const SERVICE: &str = "dev.loors.studio.cloud.v1";
    if let Some(secret) = secret {
        if !valid_native_secret(secret) {
            return Err("Invalid native credential".into());
        }
        macos::write(SERVICE, &account, secret.as_bytes())?;
        return Ok(String::new());
    }
    let bytes = macos::read(SERVICE, &account)?.ok_or("macOS Keychain credential unavailable")?;
    let text = String::from_utf8(bytes).map_err(|_| "Invalid native credential encoding")?;
    if !valid_native_secret(&text) {
        return Err("Invalid native credential".into());
    }
    Ok(text)
}

#[cfg(target_os = "linux")]
fn linux_secret_service(reference: &str, secret: Option<&str>) -> Result<String, String> {
    linux_secret_service_operation(reference, secret, false)
}

#[cfg(target_os = "linux")]
fn linux_secret_service_operation(
    reference: &str,
    secret: Option<&str>,
    remove: bool,
) -> Result<String, String> {
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    if let Some(value) = secret {
        if !valid_native_secret(value) {
            return Err("Invalid native credential".into());
        }
    }
    let value = crate::linux_secret::operate(
        crate::linux_secret::CredentialScope::Provider,
        binding,
        nonce,
        secret,
        remove,
    )?;
    if !remove && secret.is_none() && !valid_native_secret(&value) {
        return Err("Invalid native credential".into());
    }
    Ok(value)
}

#[cfg(windows)]
fn windows_credential_manager(reference: &str, secret: Option<&str>) -> Result<String, String> {
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    let target = format!("Loors/cloud/v1/{binding}/{nonce}");
    if let Some(value) = secret {
        if !valid_native_secret(value) {
            return Err("Invalid native credential".into());
        }
        crate::native_credentials::windows::write(&target, value.as_bytes())?;
        return Ok(String::new());
    }
    let bytes = crate::native_credentials::windows::read(&target)?
        .ok_or("Windows Credential Manager credential unavailable")?;
    let text = String::from_utf8(bytes).map_err(|_| "Invalid native credential encoding")?;
    if !valid_native_secret(&text) {
        return Err("Invalid native credential".into());
    }
    Ok(text)
}

fn valid_native_secret(secret: &str) -> bool {
    !secret.is_empty() && secret.len() <= 4096 && secret.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub(crate) fn remove_native_credential(reference: &str) -> Result<(), String> {
    let (_binding, _nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    #[cfg(target_os = "linux")]
    {
        linux_secret_service_operation(reference, None, true).map(|_| ())
    }
    #[cfg(windows)]
    {
        crate::native_credentials::windows::remove(&format!("Loors/cloud/v1/{_binding}/{_nonce}"))
    }
    #[cfg(target_os = "macos")]
    {
        crate::native_credentials::macos::remove(
            "dev.loors.studio.cloud.v1",
            &format!("{_binding}/{_nonce}"),
        )
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err("Native credential removal unsupported".into())
    }
}

fn native_references(providers: &[CloudProviderConfig]) -> std::collections::HashSet<String> {
    providers
        .iter()
        .filter_map(|p| {
            let reference = &p.api_key_store;
            let (binding, _) = keyring_reference_parts(reference)?;
            (binding == provider_credential_binding(p)).then(|| reference.clone())
        })
        .collect()
}

// Newly allocated credentials are discarded on ordinary save failures. Never
// remove old entries until the replacement config is successfully published.
#[derive(Default)]
pub(crate) struct NativeCredentialTransaction {
    created: Vec<String>,
    committed: bool,
}
impl NativeCredentialTransaction {
    fn store(&mut self, provider: &CloudProviderConfig, secret: &str) -> Result<String, String> {
        validate_provider_url(&provider.base_url)?;
        self.store_bound(&provider_credential_binding(provider), secret)
    }
    pub(crate) fn store_bound(&mut self, binding: &str, secret: &str) -> Result<String, String> {
        let reference = store_bound_native_credential(binding, secret)?;
        self.created.push(reference.clone());
        Ok(reference)
    }
    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
}
impl Drop for NativeCredentialTransaction {
    fn drop(&mut self) {
        if !self.committed {
            for reference in &self.created {
                if remove_native_credential(reference).is_err() {
                    eprintln!("Loors: unable to clean up a newly allocated credential");
                }
            }
        }
    }
}

fn store_bound_native_credential(binding: &str, secret: &str) -> Result<String, String> {
    if !valid_native_secret(secret) {
        return Err("Native credentials must be printable ASCII, 1 to 4096 bytes".into());
    }
    if binding.len() != 64 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid credential binding".into());
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot generate credential identifier")?;
    let reference = format!("keyring:loors-v1:{}:{}", binding, hex::encode(nonce));
    #[cfg(target_os = "linux")]
    {
        let result = linux_secret_service(&reference, Some(secret)).and_then(|_| {
            if linux_secret_service(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                eprintln!("Loors: failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(windows)]
    {
        let result = windows_credential_manager(&reference, Some(secret)).and_then(|_| {
            if windows_credential_manager(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                eprintln!("Loors: failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(target_os = "macos")]
    {
        let result = macos_keychain(&reference, Some(secret)).and_then(|_| {
            if macos_keychain(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                eprintln!("Loors: failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = reference;
        Err("Native credential storage is not supported on this platform".into())
    }
}

pub(crate) fn read_bound_native_credential(
    binding: &str,
    reference: &str,
) -> Result<String, String> {
    let (actual, _) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    if actual != binding {
        return Err("Credential binding mismatch".into());
    }
    #[cfg(target_os = "linux")]
    {
        linux_secret_service(reference, None)
    }
    #[cfg(windows)]
    {
        windows_credential_manager(reference, None)
    }
    #[cfg(target_os = "macos")]
    {
        macos_keychain(reference, None)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err("Native credential storage unsupported".into())
    }
}

fn resolve_provider_api_key(provider: &CloudProviderConfig) -> Result<String, String> {
    let reference = if provider.api_key_is_ref {
        &provider.api_key_store
    } else {
        &provider.api_key
    };
    if reference.starts_with("keyring:") {
        return read_bound_native_credential(&provider_credential_binding(provider), reference);
    }
    Ok(resolve_api_key(
        &provider.api_key,
        provider.api_key_is_ref,
        &provider.api_key_store,
    ))
}

#[cfg(test)]
fn save_cloud_providers_to(path: &Path, providers: &[CloudProviderConfig]) -> Result<(), String> {
    let _guard = PROVIDER_CONFIG_WRITE_LOCK
        .lock()
        .map_err(|_| "Provider configuration lock unavailable")?;
    save_cloud_providers_unlocked(path, providers)
}

fn save_cloud_providers_unlocked(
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
                eprintln!("Loors: obsolete credential could not be removed from the system store");
            }
        }
    }
    Ok(())
}

pub fn is_cloud_model(model_path: &str) -> bool {
    model_path.trim().starts_with("cloud::")
}

pub const DEFAULT_LOCAL_API_CONTEXT: u32 = 8192;

pub fn is_local_api_model(model_path: &str) -> bool {
    parse_cloud_model(model_path)
        .is_some_and(|(provider, _)| matches!(provider.as_str(), "ollama" | "lmstudio"))
}

pub fn local_api_context(override_ctx: Option<u32>, profile_ctx: u32) -> u32 {
    override_ctx
        .filter(|&ctx| ctx > 0)
        .or_else(|| (profile_ctx > 0).then_some(profile_ctx))
        .unwrap_or(DEFAULT_LOCAL_API_CONTEXT)
}

pub fn parse_cloud_model(model_path: &str) -> Option<(String, String)> {
    let trimmed = model_path.trim();
    let mut parts = trimmed.splitn(3, "::");
    let prefix = parts.next()?;
    if prefix != "cloud" {
        return None;
    }
    let provider_id = parts.next()?.trim();
    let model_id = parts.next()?.trim();
    if provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    Some((provider_id.to_string(), model_id.to_string()))
}

pub fn expand_env_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(name) = trimmed
        .strip_prefix("env:")
        .or_else(|| trimmed.strip_prefix("${").and_then(|s| s.strip_suffix('}')))
    {
        std::env::var(name).unwrap_or_default()
    } else if trimmed.starts_with("keyring:") {
        // Native references require provider-bound resolution; never send the reference as a secret.
        String::new()
    } else {
        trimmed.to_string()
    }
}

pub fn is_secure_ref(api_key: &str, api_key_is_ref: bool) -> bool {
    api_key_is_ref
        && (api_key.starts_with("env:") || (api_key.starts_with("${") && api_key.ends_with('}')))
}

pub fn resolve_api_key(api_key: &str, api_key_is_ref: bool, api_key_store: &str) -> String {
    if api_key_is_ref && !api_key_store.is_empty() {
        if !is_secure_ref(api_key_store, true) {
            return String::new();
        }
        return expand_env_key(api_key_store);
    }
    expand_env_key(api_key)
}

fn is_loopback_provider(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(|c| c == '[' || c == ']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

fn parsed_provider_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "Invalid provider base URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Provider base URL must be HTTP(S) without credentials, query or fragment".into(),
        );
    }
    if url.scheme() == "http" && !is_loopback_provider(&url) {
        return Err(
            "Remote provider URLs must use HTTPS; plain HTTP is only allowed on loopback".into(),
        );
    }
    Ok(url)
}

fn provider_client(base_url: &str) -> Result<reqwest::ClientBuilder, String> {
    let url = parsed_provider_url(base_url)?;
    // In particular, custom x-api-key headers must never be forwarded to a
    // redirected origin. Keep remote proxy support, but bypass proxies locally.
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    Ok(if is_loopback_provider(&url) {
        builder.no_proxy()
    } else {
        builder
    })
}

fn validate_provider_url(raw: &str) -> Result<bool, String> {
    Ok(is_loopback_provider(&parsed_provider_url(raw)?))
}

fn default_provider_env_var(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "gemini" => Some("GEMINI_API_KEY"),
        "github" => Some("GITHUB_TOKEN"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "deepseek" => Some("DEEPSEEK_API_KEY"),
        "qwen" => Some("DASHSCOPE_API_KEY"),
        "mistral" => Some("MISTRAL_API_KEY"),
        "xai" => Some("XAI_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "moonshot" => Some("MOONSHOT_API_KEY"),
        "together" => Some("TOGETHER_API_KEY"),
        "fireworks" => Some("FIREWORKS_API_KEY"),
        "cerebras" => Some("CEREBRAS_API_KEY"),
        _ => None,
    }
}

async fn provider_api_key(provider: &CloudProviderConfig) -> Result<String, String> {
    let provider = provider.clone();
    let has_configured = !provider.api_key.trim().is_empty()
        || provider.api_key_is_ref
        || !provider.api_key_store.trim().is_empty();
    let key = tokio::task::spawn_blocking({
        let provider = provider.clone();
        move || resolve_provider_api_key(&provider)
    })
    .await
    .map_err(|_| "Credential worker failed")??;
    if key.trim().is_empty() && has_configured {
        return Err("Configured provider credential is unavailable".into());
    }
    if key.trim().is_empty() && !has_configured {
        if let Some(env_name) = default_provider_env_var(&provider.id) {
            if let Ok(env_key) = std::env::var(env_name) {
                if !env_key.trim().is_empty() {
                    return Ok(env_key.trim().to_string());
                }
            }
        }
    }
    Ok(key)
}

fn validate_completed_tool_calls(calls: &BTreeMap<usize, ToolCall>) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for call in calls.values() {
        if call.id.is_empty()
            || !ids.insert(call.id.as_str())
            || call.function.name.is_empty()
            || call.function.name.len() > 256
            || call.id.len() > 256
        {
            return Err("Invalid or duplicate provider tool call".into());
        }
        if !serde_json::from_str::<Value>(&call.function.arguments)
            .is_ok_and(|value| value.is_object())
        {
            return Err("Tool arguments must be a valid JSON object".into());
        }
    }
    Ok(())
}

async fn bounded_provider_json(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Value, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Provider response read failed")?
    {
        if chunk.len() > limit - bytes.len() {
            return Err("Provider response exceeds size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid provider JSON".into())
}

pub async fn fetch_provider_models(provider: &CloudProviderConfig) -> Result<Vec<String>, String> {
    let base_url = provider.base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err(format!(
            "Enter the base URL for '{}' before loading the models.",
            provider.name
        ));
    }

    let api_key = provider_api_key(provider).await?;
    let is_local_url = validate_provider_url(base_url)?;
    if api_key.is_empty() && !is_local_url {
        return Err(format!(
            "Introduce tu API Key para '{}' antes de conectar.",
            provider.name
        ));
    }

    let url = if provider.kind == "anthropic" {
        if base_url.ends_with("/v1") {
            format!("{base_url}/models")
        } else {
            format!("{base_url}/v1/models")
        }
    } else if base_url.ends_with("/models") {
        base_url.to_string()
    } else {
        format!("{base_url}/models")
    };

    let client = provider_client(base_url)?
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let mut req = client.get(&url);
    if provider.kind == "anthropic" {
        req = req
            .header("x-api-key", &api_key)
            .header("anthropic-version", "2023-06-01");
    } else if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Could not connect to {} ({url}): {e}", provider.name))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!(
            "Error {status} al consultar modelos de '{}'",
            provider.name
        ));
    }

    let val: Value = bounded_provider_json(resp, 4 * 1024 * 1024).await?;

    let raw_items: Vec<&Value> = if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        arr.iter().collect()
    } else if let Some(arr) = val.get("models").and_then(|v| v.as_array()) {
        arr.iter().collect()
    } else if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else {
        Vec::new()
    };

    let is_openai_official = parsed_provider_url(base_url)?.host_str() == Some("api.openai.com");
    let mut ids: Vec<String> = Vec::new();
    for item in raw_items {
        let raw_id = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let Some(id) = raw_id else {
            continue;
        };
        let cleaned = id.strip_prefix("models/").unwrap_or(id);
        let lower = cleaned.to_ascii_lowercase();
        if is_openai_official
            && (lower.contains("embedding")
                || lower.contains("whisper")
                || lower.contains("tts")
                || lower.contains("dall-e")
                || lower.contains("moderation")
                || lower.contains("babbage")
                || lower.contains("davinci")
                || lower.contains("realtime")
                || lower.contains("transcribe")
                || lower.contains("audio")
                || lower.contains("sora")
                || lower.contains("image"))
        {
            continue;
        }
        if !ids.iter().any(|existing| existing == cleaned) {
            ids.push(cleaned.to_string());
        }
    }

    ids.sort();
    if ids.is_empty() {
        return Err(format!(
            "The '{}' API responded correctly but returned no available models.",
            provider.name
        ));
    }
    Ok(ids)
}

pub async fn embed_texts_cloud(
    model_spec: &str,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let (provider_id, model_id) = parse_cloud_model(model_spec)
        .ok_or_else(|| format!("Invalid embeddings model identifier: '{model_spec}'"))?;

    let providers = load_cloud_providers();
    let provider = providers
        .into_iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| {
            format!("Provider '{provider_id}' not found. Configure it in Models -> APIs / Cloud.")
        })?;

    if provider.kind == "anthropic" {
        return Err("Anthropic no expone un endpoint /embeddings; usa OpenAI, Gemini, Mistral, Ollama, LM Studio u otro proveedor compatible.".into());
    }

    let base_url = provider.base_url.trim().trim_end_matches('/').to_string();
    if base_url.is_empty() {
        return Err(format!(
            "Provider '{}' has no Base URL configured.",
            provider.name
        ));
    }
    let parsed_base = parsed_provider_url(&base_url)?;
    let api_key = provider_api_key(&provider).await?;
    let is_local_url = is_loopback_provider(&parsed_base);
    if api_key.is_empty() && !is_local_url {
        return Err(format!(
            "Missing API key for '{}'. Configure it in Models -> APIs / Cloud.",
            provider.name
        ));
    }

    let url = if base_url.ends_with("/embeddings") {
        base_url.clone()
    } else {
        format!("{base_url}/embeddings")
    };
    let client = provider_client(&base_url)?
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .map_err(|e| format!("Could not create the embeddings HTTP client: {e}"))?;

    let mut out = Vec::with_capacity(inputs.len());
    for batch in inputs.chunks(64) {
        let mut req = client.post(&url).json(&json!({
            "model": model_id,
            "input": batch,
        }));
        if !api_key.is_empty() {
            req = req.bearer_auth(&api_key);
        }
        let resp = req.send().await.map_err(|e| {
            format!(
                "Could not connect to the embeddings of '{}': {e}",
                provider.name
            )
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            return Err(format!(
                "Provider '{}' returned HTTP {status} on /embeddings.",
                provider.name
            ));
        }
        let val = bounded_provider_json(resp, 32 * 1024 * 1024).await?;
        out.extend(super::embeddings::parse_embedding_response(
            &val,
            batch.len(),
        )?);
    }

    Ok(out)
}

/// Seconds the provider asked us to wait, carried in the error text as `[retry-after=N]`.
fn retry_after_note(headers: &reqwest::header::HeaderMap) -> String {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| format!(" [retry-after={secs}]"))
        .unwrap_or_default()
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Rate limited: wait and try the same model again.
    RateLimited(Option<u64>),
    /// The provider is failing or unreachable: another model may answer.
    Unavailable,
    /// Anything else (bad request, auth, cancel, policy): do not hide it behind another model.
    Fatal,
}

fn classify_failure(err: &str) -> Failure {
    if err == "__CANCELLED__" {
        return Failure::Fatal;
    }
    if err.contains("error 429") {
        let wait = err
            .split("[retry-after=")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .and_then(|n| n.parse().ok());
        return Failure::RateLimited(wait);
    }
    let server_error = [
        "error 500",
        "error 502",
        "error 503",
        "error 504",
        "error 529",
    ]
    .iter()
    .any(|code| err.contains(code));
    if server_error || err.starts_with("Could not connect") || err.contains("timed out") {
        return Failure::Unavailable;
    }
    Failure::Fatal
}

/// `LOORS_MODEL_FALLBACKS="cloud::a::big>cloud::b::backup>cloud::c::last;other>..."`: for each
/// model, the ones to try in order when it is rate limited or down.
fn fallback_chain(spec: &str, model_path: &str) -> Vec<String> {
    spec.split(';')
        .map(|rule| {
            rule.split('>')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .collect::<Vec<_>>()
        })
        .find(|chain| {
            chain
                .first()
                .is_some_and(|primary| *primary == model_path.trim())
        })
        .map(|chain| chain.iter().skip(1).map(|m| m.to_string()).collect())
        .unwrap_or_default()
}

const MAX_RATE_LIMIT_RETRIES: u32 = 2;
const MAX_RATE_LIMIT_WAIT_SECS: u64 = 30;

/// Calls a cloud model. When it is rate limited the call waits (honouring `Retry-After`) and
/// tries again; when it is down, the models in `LOORS_MODEL_FALLBACKS` are tried in turn.
/// Nothing is retried once the first token has been delivered, so a caller never sees two answers.
pub async fn chat_stream_cloud<F>(
    model_path: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, String>
where
    F: FnMut(bool, &str),
{
    let fallbacks = fallback_chain(
        &std::env::var("LOORS_MODEL_FALLBACKS").unwrap_or_default(),
        model_path,
    );
    let mut models = vec![model_path.to_string()];
    models.extend(fallbacks);
    let mut last_err = String::new();
    for (position, model) in models.iter().enumerate() {
        let mut rate_limit_retries = 0;
        loop {
            let mut emitted = false;
            let result = {
                let mut tracking = |reasoning: bool, tok: &str| {
                    emitted = true;
                    on_token(reasoning, tok);
                };
                chat_stream_cloud_once(model, request.clone(), cancel, &mut tracking).await
            };
            let err = match result {
                Ok(response) => {
                    if position > 0 {
                        eprintln!("Model fallback: '{model_path}' failed, answered by '{model}'.");
                    }
                    return Ok(response);
                }
                Err(err) => err,
            };
            if emitted {
                return Err(err);
            }
            match classify_failure(&err) {
                Failure::Fatal => return Err(err),
                Failure::RateLimited(wait) if rate_limit_retries < MAX_RATE_LIMIT_RETRIES => {
                    rate_limit_retries += 1;
                    let secs = wait
                        .unwrap_or(1u64 << rate_limit_retries)
                        .clamp(1, MAX_RATE_LIMIT_WAIT_SECS);
                    cloud_wait(tokio::time::sleep(Duration::from_secs(secs)), cancel).await?;
                }
                Failure::RateLimited(_) | Failure::Unavailable => {
                    last_err = err;
                    break;
                }
            }
        }
    }
    Err(last_err)
}

async fn chat_stream_cloud_once<F>(
    model_path: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    on_token: F,
) -> Result<ChatResponse, String>
where
    F: FnMut(bool, &str),
{
    let (provider_id, model_id) = parse_cloud_model(model_path)
        .ok_or_else(|| format!("Invalid cloud model identifier: '{model_path}'"))?;

    let providers = load_cloud_providers();
    let provider = providers
        .into_iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| {
            format!("Provider '{provider_id}' not found. Configure it in Models -> APIs / Cloud.")
        })?;

    let base_url = provider.base_url.trim().trim_end_matches('/').to_string();
    if base_url.is_empty() {
        return Err(format!(
            "Provider '{}' has no Base URL configured.",
            provider.name
        ));
    }

    let parsed_base = parsed_provider_url(&base_url)?;
    let api_key = provider_api_key(&provider).await?;
    let is_local_url = is_loopback_provider(&parsed_base);
    if api_key.is_empty() && !is_local_url {
        return Err(format!(
            "Missing API key for '{}'. Configure it in Models -> APIs / Cloud.",
            provider.name
        ));
    }

    let offered = request.tools.clone();
    let mut request = request;
    let policy = crate::pii::PiiPolicy::from_env();
    let mut pii_map = crate::pii::TokenMap::default();
    let protect = policy.applies_to(&provider.id, is_local_url);
    if protect {
        apply_pii_policy(&policy, &provider.name, &mut request.messages, &mut pii_map)?;
    }

    let mut on_token = on_token;
    let mut restorers = [
        crate::pii::StreamRestorer::default(),
        crate::pii::StreamRestorer::default(),
    ];
    let mut response = {
        let mut restoring = |reasoning: bool, tok: &str| {
            if pii_map.is_empty() {
                on_token(reasoning, tok);
            } else {
                let text = restorers[usize::from(reasoning)].push(&pii_map, tok);
                if !text.is_empty() {
                    on_token(reasoning, &text);
                }
            }
        };
        if provider.kind == "anthropic" {
            stream_anthropic(
                &base_url,
                &api_key,
                &model_id,
                request,
                cancel,
                &mut restoring,
            )
            .await?
        } else {
            stream_openai_compat(
                &base_url,
                &api_key,
                &model_id,
                request,
                cancel,
                &mut restoring,
            )
            .await?
        }
    };
    if !pii_map.is_empty() {
        for (idx, restorer) in restorers.iter_mut().enumerate() {
            let rest = restorer.finish(&pii_map);
            if !rest.is_empty() {
                on_token(idx == 1, &rest);
            }
        }
        response.content = pii_map.restore(&response.content);
        for call in &mut response.tool_calls {
            call.function.arguments = pii_map.restore(&call.function.arguments);
        }
    }
    super::validate_response_tools(&response.tool_calls, &offered)?;
    Ok(response)
}

/// Applies the personal-data policy to what is about to leave for a cloud provider.
fn apply_pii_policy(
    policy: &crate::pii::PiiPolicy,
    provider_name: &str,
    messages: &mut [ChatMessage],
    map: &mut crate::pii::TokenMap,
) -> Result<(), String> {
    use crate::pii::Mode;
    for message in messages.iter_mut() {
        let Some(content) = message.content.as_mut() else {
            continue;
        };
        match policy.mode {
            Mode::Off => {}
            Mode::Block => {
                if let Some(finding) = crate::pii::detect(content, policy.categories()).first() {
                    return Err(format!(
                        "Blocked: the request contains personal data ({}) and the policy does not allow sending it to '{provider_name}'.",
                        finding.category.name()
                    ));
                }
            }
            Mode::Mask => *content = crate::pii::redact(content, policy.categories(), None).0,
            Mode::Tokenize => {
                *content = crate::pii::redact(content, policy.categories(), Some(map)).0
            }
        }
    }
    Ok(())
}

async fn stream_openai_compat<F>(
    base_url: &str,
    api_key: &str,
    model_id: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, String>
where
    F: FnMut(bool, &str),
{
    let url = if base_url.ends_with("/chat/completions") {
        base_url.to_string()
    } else {
        format!("{base_url}/chat/completions")
    };

    let serialized_messages: Vec<Value> = request
        .messages
        .iter()
        .map(ChatMessage::to_openai_json)
        .collect::<Result<_, _>>()?;

    let lower_model = model_id.to_ascii_lowercase();
    let is_openai_reasoning = lower_model.starts_with("o1")
        || lower_model.starts_with("o3")
        || lower_model.starts_with("o4");

    let mut body = json!({
        "model": model_id,
        "messages": serialized_messages,
        "stream": true,
    });

    if !is_openai_reasoning {
        body["temperature"] = json!(request.temperature);
        if let Some(top_p) = request.top_p {
            body["top_p"] = json!(top_p);
        }
    }
    if let Some(max_tokens) = request.max_tokens.filter(|&v| v > 0) {
        if is_openai_reasoning {
            body["max_completion_tokens"] = json!(max_tokens);
        } else {
            body["max_tokens"] = json!(max_tokens);
        }
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools);
        body["tool_choice"] = json!("auto");
    }
    if let Some(trimmed) = super::normalize_reasoning_effort(request.reasoning_effort.as_deref()) {
        if matches!(trimmed, "low" | "medium" | "high") && is_openai_reasoning {
            body["reasoning_effort"] = json!(trimmed);
        } else if trimmed == "off"
            && lower_model.starts_with("deepseek-v4")
            && (base_url.starts_with("https://opencode.ai/")
                || base_url.starts_with("https://api.deepseek.com/"))
        {
            body["thinking"] = json!({"type": "disabled"});
        }
    }

    let client = provider_client(base_url)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let mut req_builder = client
        .post(&url)
        .header("content-type", "application/json")
        .header("HTTP-Referer", "https://github.com/loors")
        .header("X-Title", "Loors");
    if !api_key.is_empty() {
        req_builder = req_builder.bearer_auth(api_key);
    }

    let resp = cloud_wait(req_builder.json(&body).send(), cancel)
        .await?
        .map_err(|e| format!("Could not connect to the API ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!(
            "API error {status} ({model_id}){}",
            retry_after_note(resp.headers())
        ));
    }

    let mut stream = resp.bytes_stream();
    let mut sse_buf = Vec::new();
    let mut full_content = String::new();
    let mut generated_bytes = 0usize;
    let mut received_bytes = 0usize;
    let mut finish_reason: Option<String> = None;
    let mut prompt_tokens: Option<u64> = None;
    let mut completion_tokens: Option<u64> = None;
    let mut tool_calls_map: BTreeMap<usize, ToolCall> = BTreeMap::new();

    let mut received_done = false;
    'stream: while let Some(chunk_res) = cloud_wait(stream.next(), cancel).await? {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("__CANCELLED__".to_string());
        }
        let chunk = chunk_res.map_err(|e| format!("Could not read the API stream: {e}"))?;
        received_bytes = received_bytes
            .checked_add(chunk.len())
            .ok_or("Provider stream size overflow")?;
        if received_bytes > 32 * 1024 * 1024 {
            return Err("Provider stream exceeds size limit".into());
        }
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut sse_buf, piece)?;
            if !piece.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut sse_buf);
            let line = std::str::from_utf8(&raw)
                .map_err(|_| "Invalid UTF-8 in cloud SSE stream")?
                .trim();

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                received_done = true;
                break 'stream;
            }
            let parsed = serde_json::from_str::<Value>(data)
                .map_err(|_| "Invalid JSON in cloud SSE event")?;
            if parsed.get("error").is_some_and(|e| !e.is_null()) {
                return Err("Cloud provider returned a streaming error".into());
            }
            if let Some(usage) = parsed.get("usage") {
                prompt_tokens = usage
                    .get("prompt_tokens")
                    .and_then(Value::as_u64)
                    .or(prompt_tokens);
                completion_tokens = usage
                    .get("completion_tokens")
                    .and_then(Value::as_u64)
                    .or(completion_tokens);
            }
            let Some(choice) = parsed
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
            else {
                continue;
            };

            if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                finish_reason = Some(fr.to_string());
            }

            if let Some(delta) = choice.get("delta") {
                if let Some(reason_tok) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(|v| v.as_str())
                {
                    if !reason_tok.is_empty() {
                        charge_cloud_output(&mut generated_bytes, reason_tok.len())?;
                        on_token(true, reason_tok);
                    }
                }
                if let Some(tok) = delta.get("content").and_then(|v| v.as_str()) {
                    if !tok.is_empty() {
                        charge_cloud_output(&mut generated_bytes, tok.len())?;
                        full_content.push_str(tok);
                        on_token(false, tok);
                    }
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                    for (fallback_idx, tc) in tcs.iter().enumerate() {
                        let idx = tc
                            .get("index")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(fallback_idx as u64);
                        if idx >= MAX_CLOUD_TOOL_CALLS as u64 {
                            return Err("Cloud tool call index exceeds limit".into());
                        }
                        let idx = idx as usize;
                        let entry = tool_calls_map.entry(idx).or_insert_with(|| ToolCall {
                            id: format!("call_{idx}"),
                            call_type: "function".to_string(),
                            function: ToolCallFunction {
                                name: String::new(),
                                arguments: String::new(),
                            },
                        });
                        if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                            if !id.is_empty() {
                                if id.len() > 256 {
                                    return Err("Tool call ID exceeds size limit".into());
                                }
                                charge_cloud_output(&mut generated_bytes, id.len())?;
                                entry.id = id.to_string();
                            }
                        }
                        if let Some(func) = tc.get("function") {
                            if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                                if name.len() > 256usize.saturating_sub(entry.function.name.len()) {
                                    return Err("Tool name exceeds size limit".into());
                                }
                                charge_cloud_output(&mut generated_bytes, name.len())?;
                                entry.function.name.push_str(name);
                            }
                            if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                                if args.len()
                                    > (1024usize * 1024)
                                        .saturating_sub(entry.function.arguments.len())
                                {
                                    return Err("Tool arguments exceed size limit".into());
                                }
                                charge_cloud_output(&mut generated_bytes, args.len())?;
                                entry.function.arguments.push_str(args);
                            }
                        }
                    }
                }
            }
        }
    }

    if !received_done && (finish_reason.is_none() || !sse_buf.is_empty()) {
        return Err("Cloud stream ended before completion".into());
    }
    if finish_reason.as_deref() == Some("length") {
        tool_calls_map.clear();
    }
    if (finish_reason.as_deref() == Some("tool_calls")) != !tool_calls_map.is_empty() {
        return Err("Cloud stream returned incomplete tool calls".into());
    }
    validate_completed_tool_calls(&tool_calls_map)?;
    let is_local_endpoint = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "localhost" | "127.0.0.1" | "::1" | "[::1]"))
        })
        .unwrap_or(false);
    let cost_model = if is_local_endpoint { "local" } else { model_id };
    let recorded_completion =
        completion_tokens.unwrap_or_else(|| (generated_bytes as u64).div_ceil(4));
    super::record_inference_usage(cost_model, prompt_tokens.unwrap_or(0), recorded_completion);
    Ok(ChatResponse {
        tokens_per_second: None,
        prefill_ms: None,
        generation_ms: None,
        prompt_tokens,
        content: full_content,
        tool_calls: tool_calls_map.into_values().collect(),
        finish_reason,
    })
}

fn build_anthropic_messages(messages: &[ChatMessage]) -> Result<(String, Vec<Value>), String> {
    let mut system_parts: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();

    for msg in messages {
        match msg.role.as_str() {
            "system" => {
                if let Some(ref txt) = msg.content {
                    if !txt.trim().is_empty() {
                        system_parts.push(txt.clone());
                    }
                }
            }
            "tool" => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": msg.tool_call_id.clone().unwrap_or_else(|| "tool_0".to_string()),
                    "content": msg.content.clone().unwrap_or_default(),
                });
                // Merge consecutive tool_result blocks into the same user message (Anthropic requirement)
                let merged = if let Some(last) = out.last_mut() {
                    if last.get("role").and_then(|r| r.as_str()) == Some("user") {
                        if let Some(arr) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                            if arr
                                .first()
                                .and_then(|b| b.get("type"))
                                .and_then(|t| t.as_str())
                                == Some("tool_result")
                            {
                                arr.push(block.clone());
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    out.push(json!({
                        "role": "user",
                        "content": [block],
                    }));
                }
            }
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(ref txt) = msg.content {
                    if !txt.is_empty() {
                        blocks.push(json!({ "type": "text", "text": txt }));
                    }
                }
                if let Some(ref tcs) = msg.tool_calls {
                    for tc in tcs {
                        let input: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.function.name,
                            "input": input,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    out.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            _ => {
                let mut blocks: Vec<Value> = Vec::new();
                for img_path in &msg.image_paths {
                    let (mime, bytes) = super::read_image_attachment(img_path)?;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    blocks.push(json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": mime, "data": b64 }
                    }));
                }
                if let Some(ref txt) = msg.content {
                    blocks.push(json!({ "type": "text", "text": txt }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                out.push(json!({ "role": "user", "content": blocks }));
            }
        }
    }

    Ok((system_parts.join("\n\n"), out))
}

fn convert_tools_to_anthropic(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|t| {
            let func = t.get("function")?;
            let name = func.get("name")?.as_str()?;
            let description = func
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or("");
            let schema = func
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(json!({
                "name": name,
                "description": description,
                "input_schema": schema,
            }))
        })
        .collect()
}

async fn stream_anthropic<F>(
    base_url: &str,
    api_key: &str,
    model_id: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, String>
where
    F: FnMut(bool, &str),
{
    let url = if base_url.ends_with("/messages") {
        base_url.to_string()
    } else if base_url.ends_with("/v1") {
        format!("{base_url}/messages")
    } else {
        format!("{base_url}/v1/messages")
    };

    let (system_prompt, messages) = build_anthropic_messages(&request.messages)?;
    let explicit_limit = request.max_tokens.filter(|&v| v > 0);
    let mut max_tokens = explicit_limit.unwrap_or(8192);

    let thinking_budget = super::normalize_reasoning_effort(request.reasoning_effort.as_deref())
        .and_then(|eff| match eff {
            "low" => Some(1024u32),
            "medium" => Some(4096u32),
            "high" => Some(10240u32),
            _ => None,
        });

    let thinking_budget = if let Some(limit) = explicit_limit {
        thinking_budget
            .map(|budget| budget.min(limit.saturating_sub(1)))
            .filter(|&budget| budget >= 1024)
    } else {
        if let Some(budget) = thinking_budget {
            max_tokens = max_tokens.max(budget + 4096);
        }
        thinking_budget
    };

    let mut body = json!({
        "model": model_id,
        "max_tokens": max_tokens,
        "messages": messages,
        "stream": true,
    });

    if !system_prompt.is_empty() {
        body["system"] = json!(system_prompt);
    }
    if let Some(budget) = thinking_budget {
        body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
    } else {
        body["temperature"] = json!(request.temperature);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(convert_tools_to_anthropic(&request.tools));
    }

    let client = provider_client(base_url)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let resp = cloud_wait(
        client
            .post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send(),
        cancel,
    )
    .await?
    .map_err(|e| format!("Could not connect to Anthropic ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!(
            "Anthropic API error {status} ({model_id}){}",
            retry_after_note(resp.headers())
        ));
    }

    let mut stream = resp.bytes_stream();
    let mut sse_buf = Vec::new();
    let mut full_content = String::new();
    let mut generated_bytes = 0usize;
    let mut received_bytes = 0usize;
    let mut finish_reason: Option<String> = None;
    let mut prompt_tokens: Option<u64> = None;
    let mut completion_tokens: Option<u64> = None;
    let mut tool_calls_map: BTreeMap<usize, ToolCall> = BTreeMap::new();

    let mut received_stop = false;
    let mut open_tool_blocks = std::collections::HashSet::new();
    'stream: while let Some(chunk_res) = cloud_wait(stream.next(), cancel).await? {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("__CANCELLED__".to_string());
        }
        let chunk = chunk_res.map_err(|e| format!("Could not read the Anthropic stream: {e}"))?;
        received_bytes = received_bytes
            .checked_add(chunk.len())
            .ok_or("Provider stream size overflow")?;
        if received_bytes > 32 * 1024 * 1024 {
            return Err("Provider stream exceeds size limit".into());
        }
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut sse_buf, piece)?;
            if !piece.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut sse_buf);
            let line = std::str::from_utf8(&raw)
                .map_err(|_| "Invalid UTF-8 in cloud SSE stream")?
                .trim();

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() {
                continue;
            }
            let parsed = serde_json::from_str::<Value>(data)
                .map_err(|_| "Invalid JSON in Anthropic SSE event")?;
            let ev_type = parsed.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match ev_type {
                "message_start" => {
                    if let Some(usage) = parsed.get("message").and_then(|m| m.get("usage")) {
                        let input = usage
                            .get("input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let cache_read = usage
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let cache_create = usage
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let total = input
                            .saturating_add(cache_read)
                            .saturating_add(cache_create);
                        if total > 0 {
                            prompt_tokens = Some(total);
                        }
                        if let Some(out) = usage
                            .get("output_tokens")
                            .and_then(Value::as_u64)
                            .filter(|&n| n > 0)
                        {
                            completion_tokens = Some(out);
                        }
                    }
                }
                "content_block_start" => {
                    let idx = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(block) = parsed.get("content_block") {
                        if block.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                            let id = block
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool_0")
                                .to_string();
                            let name = block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if tool_calls_map.len() >= MAX_CLOUD_TOOL_CALLS {
                                return Err("Too many Anthropic tool calls".into());
                            }
                            if name.is_empty()
                                || name.len() > 256
                                || id.is_empty()
                                || id.len() > 256
                            {
                                return Err("Invalid Anthropic tool identity".into());
                            }
                            charge_cloud_output(&mut generated_bytes, id.len())?;
                            charge_cloud_output(&mut generated_bytes, name.len())?;
                            if tool_calls_map.contains_key(&idx) || !open_tool_blocks.insert(idx) {
                                return Err("Duplicate Anthropic tool block".into());
                            }
                            tool_calls_map.insert(
                                idx,
                                ToolCall {
                                    id,
                                    call_type: "function".to_string(),
                                    function: ToolCallFunction {
                                        name,
                                        arguments: String::new(),
                                    },
                                },
                            );
                        }
                    }
                }
                "content_block_delta" => {
                    let idx = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(delta) = parsed.get("delta") {
                        let d_type = delta.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        match d_type {
                            "text_delta" => {
                                if let Some(txt) = delta.get("text").and_then(|v| v.as_str()) {
                                    charge_cloud_output(&mut generated_bytes, txt.len())?;
                                    full_content.push_str(txt);
                                    on_token(false, txt);
                                }
                            }
                            "thinking_delta" => {
                                if let Some(txt) = delta.get("thinking").and_then(|v| v.as_str()) {
                                    charge_cloud_output(&mut generated_bytes, txt.len())?;
                                    on_token(true, txt);
                                }
                            }
                            "input_json_delta" => {
                                if let Some(partial) =
                                    delta.get("partial_json").and_then(|v| v.as_str())
                                {
                                    if !open_tool_blocks.contains(&idx) {
                                        return Err("Unexpected Anthropic tool input delta".into());
                                    }
                                    if let Some(tc) = tool_calls_map.get_mut(&idx) {
                                        if partial.len()
                                            > (1024usize * 1024)
                                                .saturating_sub(tc.function.arguments.len())
                                        {
                                            return Err("Tool arguments exceed size limit".into());
                                        }
                                        charge_cloud_output(&mut generated_bytes, partial.len())?;
                                        tc.function.arguments.push_str(partial);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_stop" => {
                    if let Some(index) = parsed.get("index").and_then(Value::as_u64) {
                        open_tool_blocks.remove(&(index as usize));
                    }
                }
                "message_stop" => {
                    received_stop = true;
                    break 'stream;
                }
                "message_delta" => {
                    if let Some(sr) = parsed
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(|v| v.as_str())
                    {
                        finish_reason = Some(sr.to_string());
                    }
                    if let Some(out) = parsed
                        .get("usage")
                        .and_then(|u| u.get("output_tokens"))
                        .and_then(Value::as_u64)
                    {
                        completion_tokens = Some(out);
                    }
                }
                "error" => {
                    return Err("Anthropic provider reported a streaming error".into());
                }
                _ => {}
            }
        }
    }

    if finish_reason.as_deref() == Some("max_tokens") {
        finish_reason = Some("length".into());
        open_tool_blocks.clear();
        tool_calls_map.clear();
    }
    if !received_stop
        || finish_reason.is_none()
        || !open_tool_blocks.is_empty()
        || ((finish_reason.as_deref() == Some("tool_use")) != !tool_calls_map.is_empty())
    {
        return Err("Anthropic stream ended before completion".into());
    }
    if finish_reason.as_deref() == Some("tool_use") {
        finish_reason = Some("tool_calls".into());
    }
    for tc in tool_calls_map.values_mut() {
        if tc.function.arguments.trim().is_empty() {
            tc.function.arguments = "{}".to_string();
        }
    }

    validate_completed_tool_calls(&tool_calls_map)?;
    let is_local_endpoint = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "localhost" | "127.0.0.1" | "::1" | "[::1]"))
        })
        .unwrap_or(false);
    let cost_model = if is_local_endpoint { "local" } else { model_id };
    let recorded_completion =
        completion_tokens.unwrap_or_else(|| (generated_bytes as u64).div_ceil(4));
    super::record_inference_usage(cost_model, prompt_tokens.unwrap_or(0), recorded_completion);
    Ok(ChatResponse {
        tokens_per_second: None,
        prefill_ms: None,
        generation_ms: None,
        prompt_tokens,
        content: full_content,
        tool_calls: tool_calls_map.into_values().collect(),
        finish_reason,
    })
}

const MAX_GENERATED_IMAGE: usize = 32 * 1024 * 1024;
const MAX_IMAGE_JSON: usize = 48 * 1024 * 1024;

async fn bounded_image_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err("Image API response exceeds size limit".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Failed reading image response")?
    {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err("Image API response exceeds size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// Provider-returned URLs are untrusted. Only fetch from the already
// configured origin, without credentials or redirects. Signed queries are OK.
fn validate_image_url(base: &reqwest::Url, raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid generated image URL")?;
    if url.origin() != base.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Generated image URL must use the configured provider origin; request base64 output instead".into());
    }
    Ok(url)
}

fn generated_image_extension(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        Ok("png")
    } else if bytes.len() >= 4
        && bytes.starts_with(&[0xff, 0xd8, 0xff])
        && bytes.ends_with(&[0xff, 0xd9])
    {
        Ok("jpg")
    } else if bytes.len() >= 16 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Ok("webp")
    } else {
        Err("Generated image is not a supported PNG, JPEG or WebP payload".into())
    }
}

// Built-in providers whose API serves OpenAI-style /images/generations.
// Every other built-in is chat-only, so an image prompt must never go there.
// Custom providers are the user's own endpoints and stay eligible.
const IMAGE_CAPABLE_BUILTINS: &[&str] = &["openai", "gemini", "xai", "together", "zai"];

fn can_generate_images(provider: &CloudProviderConfig, builtin_ids: &[String]) -> bool {
    let Ok(url) = parsed_provider_url(&provider.base_url) else {
        return false;
    };
    let loopback = is_loopback_provider(&url);
    let has_credential = !provider.api_key.trim().is_empty() || provider.api_key_is_ref;
    let capable = loopback
        || IMAGE_CAPABLE_BUILTINS.contains(&provider.id.as_str())
        || !builtin_ids.iter().any(|id| id == &provider.id);
    provider.enabled && capable && (has_credential || loopback)
}

fn pick_image_provider(providers: Vec<CloudProviderConfig>) -> Option<CloudProviderConfig> {
    let builtin_ids: Vec<String> = default_providers().into_iter().map(|p| p.id).collect();
    providers
        .into_iter()
        .find(|p| can_generate_images(p, &builtin_ids))
}

pub async fn generate_image_cloud(
    prompt: &str,
    size: &str,
    model_opt: Option<&str>,
    out_dir: &Path,
) -> Result<String, String> {
    let provider = pick_image_provider(load_cloud_providers())
        .ok_or_else(|| {
            "No enabled image provider found. Configure OpenAI, Gemini, xAI, Together, Z.ai, a custom endpoint or a local image endpoint in Settings -> APIs / Cloud.".to_string()
        })?;

    let base = parsed_provider_url(&provider.base_url)?;
    let api_key = provider_api_key(&provider).await?;
    if api_key.is_empty() && !is_loopback_provider(&base) {
        return Err("Image provider credential is unavailable".into());
    }
    let url = format!(
        "{}/images/generations",
        provider.base_url.trim().trim_end_matches('/')
    );
    let model = model_opt
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("gpt-image-1");

    let body = json!({
        "model": model,
        "prompt": prompt,
        "size": if size.trim().is_empty() { "1024x1024" } else { size.trim() },
        "n": 1,
        "response_format": "b64_json",
    });

    let client = provider_client(&provider.base_url)?
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut req = client.post(&url).json(&body);
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Image generation request failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!("Image API error {status}"));
    }

    let raw = bounded_image_body(resp, MAX_IMAGE_JSON).await?;
    let payload: Value = serde_json::from_slice(&raw).map_err(|_| "Invalid image API JSON")?;
    drop(raw);
    let first = payload
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "Image API returned empty data array.".to_string())?;

    let bytes = if let Some(b64) = first.get("b64_json").and_then(|v| v.as_str()) {
        use base64::Engine;
        if b64.len() > MAX_GENERATED_IMAGE.div_ceil(3) * 4 {
            return Err("Encoded generated image exceeds size limit".into());
        }
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Failed to decode base64 image: {e}"))?
    } else if let Some(img_url) = first.get("url").and_then(|v| v.as_str()) {
        let download_url = validate_image_url(&base, img_url)?;
        let response = client
            .get(download_url)
            .send()
            .await
            .map_err(|_| "Failed downloading generated image")?;
        if !response.status().is_success() {
            return Err(format!(
                "Generated image download returned HTTP {}",
                response.status()
            ));
        }
        bounded_image_body(response, MAX_GENERATED_IMAGE).await?
    } else {
        return Err("Image API response contained neither b64_json nor url.".to_string());
    };

    if bytes.len() > MAX_GENERATED_IMAGE {
        return Err("Generated image exceeds size limit".into());
    }
    let extension = generated_image_extension(&bytes)?;
    use std::io::Write;
    fs::create_dir_all(out_dir).map_err(|e| format!("Failed creating output dir: {e}"))?;
    let mut temporary = tempfile::Builder::new()
        .prefix("img-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(out_dir)
        .map_err(|e| e.to_string())?;
    temporary.write_all(&bytes).map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    let (_, dest) = temporary
        .keep()
        .map_err(|e| format!("Failed saving generated image: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {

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
        assert!(
            pick_image_provider(vec![configured("anthropic"), configured("openrouter")]).is_none()
        );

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
}

#[cfg(test)]
mod credential_redaction_tests {
    use super::*;
    #[test]
    fn debug_does_not_expose_api_key() {
        let mut provider = default_providers().remove(0);
        provider.api_key = "test-secret-not-for-logs".into();
        assert!(!format!("{provider:?}").contains(&provider.api_key));
    }
}

#[cfg(test)]
mod credential_persistence_tests {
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
}

#[cfg(all(test, unix))]
mod provider_file_security_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    #[test]
    fn private_config_and_symlink_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        save_cloud_providers_to(&path, &default_providers()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let link = dir.path().join("link.json");
        symlink(&path, &link).unwrap();
        assert!(read_provider_config(&link).is_err());
        assert!(save_cloud_providers_to(&link, &default_providers()).is_err());
    }
    #[test]
    fn generated_image_downloads_cannot_change_origin() {
        let base = parsed_provider_url("https://example.com/v1").unwrap();
        assert!(validate_image_url(&base, "https://example.com/image.png?signature=test").is_ok());
        for url in [
            "https://other.example/img.png",
            "http://example.com/image.png",
            "http://127.0.0.1/private",
            "https://example.com:444/image.png",
            "https://user@example.com/image.png",
            "file:///tmp/image.png",
        ] {
            assert!(validate_image_url(&base, url).is_err());
        }
    }

    #[test]
    fn generated_image_extension_rejects_non_image_payloads() {
        let mut png = vec![0; 33];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        assert_eq!(generated_image_extension(&png).unwrap(), "png");
        assert_eq!(
            generated_image_extension(&[0xff, 0xd8, 0xff, 0xff, 0xd9]).unwrap(),
            "jpg"
        );
        assert!(generated_image_extension(b"<html>error</html>").is_err());
        assert!(generated_image_extension(b"<svg/>").is_err());
        assert!(generated_image_extension(b"").is_err());
    }

    #[test]
    fn provider_url_validation_uses_host_and_requires_remote_tls() {
        for local in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1",
            "http://127.0.0.2/v1",
        ] {
            assert!(is_loopback_provider(&parsed_provider_url(local).unwrap()));
        }
        for remote in [
            "https://localhost.example.com/v1",
            "https://example.com/localhost",
            "https://example.com/127.0.0.1",
            "https://api.openai.com/v1",
        ] {
            assert!(!is_loopback_provider(&parsed_provider_url(remote).unwrap()));
        }
        for invalid in [
            "http://example.com/v1",
            "http://192.168.1.2/v1",
            "http://localhost.example.com/v1",
            "https://user:pass@example.com/v1",
            "https://example.com/v1?key=secret",
            "https://example.com/v1#fragment",
            "file:///etc/passwd",
            "ftp://localhost/v1",
        ] {
            assert!(parsed_provider_url(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn cloud_sse_and_output_limits_are_enforced_before_append() {
        let mut line = vec![0; MAX_CLOUD_SSE_LINE - 1];
        assert!(append_cloud_sse(&mut line, b"x").is_ok());
        assert!(append_cloud_sse(&mut line, b"x").is_err());
        assert_eq!(line.len(), MAX_CLOUD_SSE_LINE);
        let mut output = MAX_CLOUD_OUTPUT - 1;
        assert!(charge_cloud_output(&mut output, 1).is_ok());
        assert!(charge_cloud_output(&mut output, 1).is_err());
        assert_eq!(output, MAX_CLOUD_OUTPUT);
    }

    #[tokio::test]
    async fn cloud_cancellation_interrupts_pending_reads() {
        let flag = Arc::new(AtomicBool::new(false));
        let other = flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            other.store(true, Ordering::SeqCst);
        });
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            cloud_wait(std::future::pending::<()>(), Some(&flag)),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "__CANCELLED__");
    }
}

#[cfg(test)]
mod pii_policy_tests {
    use super::*;
    use crate::pii::{PiiPolicy, TokenMap};

    fn msg(text: &str) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
            image_paths: vec![],
        }
    }

    #[test]
    fn tokenize_replaces_and_restores_and_block_refuses() {
        let text = "Escribe a ana@example.com sobre ES91 2100 0418 4502 0005 1332";
        let policy = PiiPolicy::parse("tokenize", "", "").unwrap();
        let mut messages = vec![msg(text)];
        let mut map = TokenMap::default();
        apply_pii_policy(&policy, "p", &mut messages, &mut map).unwrap();
        let sent = messages[0].content.clone().unwrap();
        assert!(!sent.contains("ana@example.com") && !sent.contains("2100"));
        assert_eq!(map.restore(&sent), text);

        let block = PiiPolicy::parse("block", "", "").unwrap();
        let err =
            apply_pii_policy(&block, "p", &mut [msg(text)], &mut TokenMap::default()).unwrap_err();
        assert!(err.contains("personal data"));
        assert!(
            apply_pii_policy(&block, "p", &mut [msg("hola")], &mut TokenMap::default()).is_ok()
        );
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn failures_are_told_apart() {
        assert_eq!(
            classify_failure("API error 429 Too Many Requests (m) [retry-after=7]"),
            Failure::RateLimited(Some(7))
        );
        assert_eq!(
            classify_failure("Anthropic API error 429 Too Many Requests (m)"),
            Failure::RateLimited(None)
        );
        assert_eq!(
            classify_failure("API error 503 Service Unavailable (m)"),
            Failure::Unavailable
        );
        assert_eq!(
            classify_failure("Could not connect to the API (http://x): timeout"),
            Failure::Unavailable
        );
        assert_eq!(
            classify_failure("API error 401 Unauthorized (m)"),
            Failure::Fatal
        );
        assert_eq!(
            classify_failure("API error 400 Bad Request (m)"),
            Failure::Fatal
        );
        assert_eq!(classify_failure("__CANCELLED__"), Failure::Fatal);
    }

    #[test]
    fn the_fallback_chain_belongs_to_one_model() {
        let spec = "cloud::a::big>cloud::b::backup>cloud::c::last; cloud::x::y>cloud::z::w";
        assert_eq!(
            fallback_chain(spec, "cloud::a::big"),
            vec!["cloud::b::backup", "cloud::c::last"]
        );
        assert_eq!(fallback_chain(spec, "cloud::x::y"), vec!["cloud::z::w"]);
        assert!(fallback_chain(spec, "cloud::b::backup").is_empty());
        assert!(fallback_chain("", "cloud::a::big").is_empty());
    }

    #[test]
    fn retry_after_is_carried_in_the_error_text() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "12".parse().unwrap());
        assert_eq!(retry_after_note(&headers), " [retry-after=12]");
        assert_eq!(retry_after_note(&reqwest::header::HeaderMap::new()), "");
    }
}
