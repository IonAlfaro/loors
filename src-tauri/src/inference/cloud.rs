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
    } else { Ok(future.await) }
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

async fn cloud_error_body(mut response: reqwest::Response) -> String {
    let mut bytes = Vec::new();
    const LIMIT: usize = 8192;
    while bytes.len() < LIMIT {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let count = chunk.len().min(LIMIT - bytes.len());
                bytes.extend_from_slice(&chunk[..count]);
            }
            _ => break,
        }
    }
    let mut message = String::from_utf8_lossy(&bytes).into_owned();
    if bytes.len() == LIMIT { message.push_str(" [truncated]"); }
    message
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
    pub models: Vec<String>,
    pub enabled: bool,
}

impl std::fmt::Debug for CloudProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudProviderConfig")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("api_key", &"[REDACTED]")
            .field("models", &self.models)
            .field("enabled", &self.enabled)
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
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "anthropic".to_string(),
            name: "Anthropic / Claude".to_string(),
            kind: "anthropic".to_string(),
            base_url: "https://api.anthropic.com".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "gemini".to_string(),
            name: "Google Gemini".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "github".to_string(),
            name: "GitHub Models / Copilot".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://models.inference.ai.azure.com".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "openrouter".to_string(),
            name: "OpenRouter".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "https://opencode.ai/zen/v1".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "lmstudio".to_string(),
            name: "LM Studio".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "http://127.0.0.1:1234/v1".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
        CloudProviderConfig {
            id: "ollama".to_string(),
            name: "Ollama".to_string(),
            kind: "openai_compat".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            api_key: String::new(),
            models: Vec::new(),
            enabled: false,
        },
    ]
}

fn providers_config_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("providers.json")
}

pub fn load_cloud_providers() -> Vec<CloudProviderConfig> {
    let path = providers_config_path();
    #[cfg(windows)]
    {
        // Retry on subsequent loads if the file is busy or DPAPI is unavailable.
        // Never remove legacy credentials until the encrypted replacement is durable.
        let _ = migrate_windows_credentials(&path);
    }
    load_cloud_providers_from(&path)
}

const DPAPI_PREFIX: &str = "loors-dpapi-v1:";

#[cfg(windows)]
mod windows_credentials {
    use std::ffi::c_void;
    use base64::Engine as _;

    #[repr(C)]
    struct DataBlob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(input: *const DataBlob, description: *const u16,
            entropy: *const DataBlob, reserved: *mut c_void, prompt: *mut c_void,
            flags: u32, output: *mut DataBlob) -> i32;
        fn CryptUnprotectData(input: *const DataBlob, description: *mut *mut u16,
            entropy: *const DataBlob, reserved: *mut c_void, prompt: *mut c_void,
            flags: u32, output: *mut DataBlob) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn transform(bytes: &[u8], entropy: &[u8], encrypt: bool) -> Result<Vec<u8>, String> {
        let input = DataBlob { len: u32::try_from(bytes.len()).map_err(|_| "Credential too large")?, data: bytes.as_ptr() as *mut u8 };
        let entropy = DataBlob { len: u32::try_from(entropy.len()).map_err(|_| "Credential context too large")?, data: entropy.as_ptr() as *mut u8 };
        let mut output = DataBlob { len: 0, data: std::ptr::null_mut() };
        // CRYPTPROTECT_UI_FORBIDDEN; no LOCAL_MACHINE flag, so the key is
        // protected for the current Windows user rather than the whole machine.
        let success = unsafe {
            if encrypt {
                CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null_mut(),
                    std::ptr::null_mut(), 1, &mut output)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null_mut(),
                    std::ptr::null_mut(), 1, &mut output)
            }
        };
        if success == 0 || output.data.is_null() {
            if !output.data.is_null() { unsafe { LocalFree(output.data.cast()); } }
            return Err(format!("Windows credential protection failed: {}", std::io::Error::last_os_error()));
        }
        let result = unsafe {
            let data = std::slice::from_raw_parts(output.data, output.len as usize).to_vec();
            if !encrypt { std::ptr::write_bytes(output.data, 0, output.len as usize); }
            LocalFree(output.data.cast());
            data
        };
        Ok(result)
    }

    pub(super) fn protect(raw: &str, entropy: &[u8]) -> Result<String, String> {
        transform(raw.as_bytes(), entropy, true).map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub(super) fn unprotect(raw: &str, entropy: &[u8]) -> Result<String, String> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(raw)
            .map_err(|_| "Invalid encrypted Windows credential")?;
        String::from_utf8(transform(&bytes, entropy, false)?)
            .map_err(|_| "Invalid decrypted Windows credential".into())
    }
}

#[cfg(windows)]
fn credential_entropy(provider: &CloudProviderConfig) -> Result<Vec<u8>, String> {
    let url = validate_provider_url(&provider.base_url)?;
    serde_json::to_vec(&("loors-provider-v1", &provider.id, &provider.kind, url.as_str()))
        .map_err(|_| "Invalid credential context".into())
}

fn provider_api_key(provider: &CloudProviderConfig) -> Result<String, String> {
    if let Some(ciphertext) = provider.api_key.strip_prefix(DPAPI_PREFIX) {
        #[cfg(windows)]
        {
            return windows_credentials::unprotect(ciphertext, &credential_entropy(provider)?);
        }
        #[cfg(not(windows))]
        {
            let _ = ciphertext;
            return Err("This credential was encrypted for a Windows account; enter the API key again".into());
        }
    }
    Ok(expand_env_key(&provider.api_key))
}

#[cfg(windows)]
fn protect_windows_credentials(providers: &mut [CloudProviderConfig]) -> Result<bool, String> {
    let mut changed = false;
    for provider in providers {
        let raw = provider.api_key.trim();
        if raw.is_empty() || raw.starts_with(DPAPI_PREFIX) || raw == STORED_API_KEY
            || (raw.starts_with("${") && raw.ends_with('}')) {
            continue;
        }
        let encrypted = windows_credentials::protect(raw, &credential_entropy(provider)?)?;
        provider.api_key = format!("{DPAPI_PREFIX}{encrypted}");
        changed = true;
    }
    Ok(changed)
}

#[cfg(windows)]
fn migrate_windows_credentials(path: &Path) -> Result<(), String> {
    if !path.exists() { return Ok(()); }
    let _guard = lock_provider_config(path)?;
    let raw = read_provider_config(path).map_err(|e| e.to_string())?;
    let mut providers: Vec<CloudProviderConfig> = serde_json::from_str(&raw).map_err(|_| "Invalid provider configuration")?;
    if protect_windows_credentials(&mut providers)? {
        save_cloud_providers_to(path, &providers)?;
    }
    Ok(())
}

fn lock_provider_config(path: &Path) -> Result<fs::File, String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let lock = PathBuf::from(name);
    if let Ok(metadata) = fs::symlink_metadata(&lock) {
        if !metadata.is_file() { return Err("Invalid provider lock file".into()); }
    }
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(&lock).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Invalid provider lock handle".into());
    }
    file.try_lock().map_err(|_| "Provider configuration is busy; retry".to_owned())?;
    Ok(file)
}

// Existing installations may have created this file with broader permissions.
// Restrict the opened file before loading credentials; do not follow a known
// symbolic link or change the permissions of a hard-linked file.
fn read_provider_config(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Non-regular provider configuration"));
    }
    let mut file = fs::File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Non-regular provider configuration handle"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if opened.nlink() != 1 || opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Linked or replaced provider configuration"));
        }
        if opened.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    let mut raw = String::new();
    file.read_to_string(&mut raw)?;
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
                if !list.iter().any(|p| p.id == "opencode") {
                    if let Some(oc) = default_providers().into_iter().find(|p| p.id == "opencode") {
                        if let Some(or_idx) = list.iter().position(|p| p.id == "openrouter") {
                            list.insert(or_idx + 1, oc);
                        } else {
                            list.push(oc);
                        }
                    }
                }
                if !list.iter().any(|p| p.id == "lmstudio") {
                    if let Some(lm) = default_providers().into_iter().find(|p| p.id == "lmstudio") {
                        list.push(lm);
                    }
                }
                return list;
            }
        }
    }
    default_providers()
}

// This marker represents an unchanged stored credential, never the key itself.
const STORED_API_KEY: &str = "__LOORS_STORED_API_KEY__";

pub fn cloud_providers_for_ui() -> Vec<CloudProviderConfig> {
    let mut providers = load_cloud_providers();
    for provider in &mut providers {
        if !provider.api_key.trim().is_empty() {
            provider.api_key = STORED_API_KEY.to_owned();
        }
    }
    providers
}

fn resolve_stored_credential(
    provider: &CloudProviderConfig, stored: &[CloudProviderConfig],
) -> Result<CloudProviderConfig, String> {
    let mut resolved = provider.clone();
    if provider.api_key != STORED_API_KEY { return Ok(resolved); }
    let existing = stored.iter().find(|p| p.id == provider.id)
        .ok_or("Stored provider credential is no longer available")?;
    // A masked key must never be reused at a different endpoint or with a
    // different provider protocol, even if the ID is unchanged.
    if existing.kind != provider.kind ||
        validate_provider_url(&existing.base_url)? != validate_provider_url(&provider.base_url)? {
        return Err("Provider endpoint changed; enter the API key again".into());
    }
    if existing.api_key.trim().is_empty() || existing.api_key == STORED_API_KEY {
        return Err("Stored provider credential is no longer available".into());
    }
    resolved.api_key = existing.api_key.clone();
    Ok(resolved)
}

pub fn save_cloud_providers(providers: &[CloudProviderConfig]) -> Result<(), String> {
    let path = providers_config_path();
    let _guard = lock_provider_config(&path)?;
    let stored = if providers.iter().any(|p| p.api_key == STORED_API_KEY) {
        let raw = read_provider_config(&path).map_err(|e| format!("Cannot read stored provider credentials: {e}"))?;
        serde_json::from_str::<Vec<CloudProviderConfig>>(&raw)
            .map_err(|_| "Invalid stored provider configuration")?
    } else { Vec::new() };
    let mut ids = std::collections::HashSet::new();
    let mut resolved = Vec::with_capacity(providers.len());
    for provider in providers {
        if !ids.insert(provider.id.as_str()) { return Err("Duplicate provider ID".into()); }
        resolved.push(resolve_stored_credential(provider, &stored)?);
    }
    #[cfg(windows)]
    protect_windows_credentials(&mut resolved)?;
    save_cloud_providers_to(&path, &resolved)
}

pub fn save_cloud_providers_to(
    path: &Path,
    providers: &[CloudProviderConfig],
) -> Result<(), String> {
    use std::io::Write;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("No se pudo crear carpeta de proveedores: {e}"))?;
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("Refusing to replace non-regular provider configuration".into()),
        Ok(meta) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err("Refusing to replace hard-linked provider configuration".into());
                }
            }
            #[cfg(not(unix))]
            let _ = meta;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
        Err(e) => return Err(format!("Cannot inspect provider configuration: {e}")),
    }
    let json = serde_json::to_vec_pretty(providers)
        .map_err(|e| format!("Error serializando proveedores: {e}"))?;
    // Write a private file on the same filesystem and publish atomically.
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary.as_file().set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Cannot restrict provider configuration permissions: {e}"))?;
    }
    temporary.write_all(&json).map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary.persist(path).map_err(|e| format!("No se pudo guardar providers.json: {e}"))?;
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
    if trimmed.starts_with("${") && trimmed.ends_with('}') && trimmed.len() > 3 {
        let var_name = &trimmed[2..trimmed.len() - 1];
        std::env::var(var_name).unwrap_or_default()
    } else {
        trimmed.to_string()
    }
}

// Only the parsed host determines whether an endpoint is local. A remote
// hostname or path containing "localhost" is not a loopback endpoint.
fn is_loopback_provider(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost") ||
            host.trim_matches(|c| c == '[' || c == ']')
                .parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    })
}

fn validate_provider_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "Invalid provider base URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none()
        || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() {
        return Err("Provider base URL must be HTTP(S) without credentials, query or fragment".into());
    }
    if url.scheme() == "http" && !is_loopback_provider(&url) {
        return Err("Remote provider URLs must use HTTPS; plain HTTP is only allowed on loopback".into());
    }
    Ok(url)
}

fn provider_client(base_url: &str) -> Result<reqwest::ClientBuilder, String> {
    let url = validate_provider_url(base_url)?;
    // In particular, custom x-api-key headers must never be forwarded to a
    // redirected origin. Keep remote proxy support, but bypass proxies locally.
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    Ok(if is_loopback_provider(&url) { builder.no_proxy() } else { builder })
}

pub async fn fetch_provider_models(provider: &CloudProviderConfig) -> Result<Vec<String>, String> {
    let resolved;
    let provider = if provider.api_key == STORED_API_KEY {
        let raw = read_provider_config(&providers_config_path())
            .map_err(|e| format!("Cannot read stored provider credentials: {e}"))?;
        let stored: Vec<CloudProviderConfig> = serde_json::from_str(&raw)
            .map_err(|_| "Invalid stored provider configuration")?;
        resolved = resolve_stored_credential(provider, &stored)?;
        &resolved
    } else { provider };
    let base_url = provider.base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err(format!(
            "Introduce la URL base para '{}' antes de cargar los modelos.",
            provider.name
        ));
    }

    let parsed_base = validate_provider_url(&base_url)?;
    let api_key = provider_api_key(&provider)?;
    let is_local_url = is_loopback_provider(&parsed_base);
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
        .map_err(|e| format!("Error creando cliente HTTP: {e}"))?;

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
        .map_err(|e| format!("No se pudo conectar con {} ({url}): {e}", provider.name))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let brief: String = body.chars().take(240).collect();
        return Err(format!(
            "Error {status} al consultar modelos de '{}': {brief}",
            provider.name
        ));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Respuesta JSON inválida desde {url}: {e}"))?;

    let raw_items: Vec<&Value> = if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        arr.iter().collect()
    } else if let Some(arr) = val.get("models").and_then(|v| v.as_array()) {
        arr.iter().collect()
    } else if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else {
        Vec::new()
    };

    let is_openai_official = parsed_base.host_str() == Some("api.openai.com");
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
            "La API de '{}' respondió correctamente pero no devolvió modelos disponibles.",
            provider.name
        ));
    }
    Ok(ids)
}

pub async fn chat_stream_cloud<F>(
    model_path: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    on_token: F,
) -> Result<ChatResponse, String>
where
    F: FnMut(bool, &str),
{
    let (provider_id, model_id) = parse_cloud_model(model_path)
        .ok_or_else(|| format!("Identificador de modelo cloud inválido: '{model_path}'"))?;

    let providers = load_cloud_providers();
    let provider = providers
        .into_iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| {
            format!(
                "Proveedor '{provider_id}' no encontrado. Configúralo en Modelos -> APIs / Cloud."
            )
        })?;

    let base_url = provider.base_url.trim().trim_end_matches('/').to_string();
    if base_url.is_empty() {
        return Err(format!(
            "El proveedor '{}' no tiene Base URL configurada.",
            provider.name
        ));
    }

    let parsed_base = validate_provider_url(&base_url)?;
    let api_key = provider_api_key(&provider)?;
    let is_local_url = is_loopback_provider(&parsed_base);
    if api_key.is_empty() && !is_local_url {
        return Err(format!(
            "Falta la API Key para '{}'. Configúrala en Modelos -> APIs / Cloud.",
            provider.name
        ));
    }

    let offered = request.tools.clone();
    let response = if provider.kind == "anthropic" {
        stream_anthropic(&base_url, &api_key, &model_id, request, cancel, on_token).await?
    } else {
        stream_openai_compat(&base_url, &api_key, &model_id, request, cancel, on_token).await?
    };
    super::validate_response_tools(&response.tool_calls, &offered)?;
    Ok(response)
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
        .map(|m| m.to_openai_json())
        .collect();

    let lower_model = model_id.to_ascii_lowercase();
    let is_openai_reasoning =
        lower_model.starts_with("o1") || lower_model.starts_with("o3") || lower_model.starts_with("o4");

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
    if let Some(ref effort) = request.reasoning_effort {
        let trimmed = effort.trim().to_ascii_lowercase();
        if matches!(trimmed.as_str(), "low" | "medium" | "high") && is_openai_reasoning {
            body["reasoning_effort"] = json!(trimmed);
        }
    }

    let client = provider_client(base_url)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Error creando cliente HTTP: {e}"))?;

    let mut req_builder = client
        .post(&url)
        .header("content-type", "application/json")
        .header("HTTP-Referer", "https://github.com/loors")
        .header("X-Title", "Loors");
    if !api_key.is_empty() {
        req_builder = req_builder.bearer_auth(api_key);
    }

    let resp = cloud_wait(req_builder
        .json(&body)
        .send(), cancel).await?
        .map_err(|e| format!("Error conectando con API ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = cloud_wait(tokio::time::timeout(Duration::from_secs(5),
            cloud_error_body(resp)), cancel).await?
            .unwrap_or_else(|_| "Error response body timed out".into());
        return Err(format!("API error {status} ({model_id}): {text}"));
    }

    let mut stream = resp.bytes_stream();
    let mut sse_buf = Vec::new();
    let mut full_content = String::new();
    let mut generated_bytes = 0usize;
    let mut finish_reason: Option<String> = None;
    let mut tool_calls_map: BTreeMap<usize, ToolCall> = BTreeMap::new();

    let mut received_done = false;
    'stream: while let Some(chunk_res) = cloud_wait(stream.next(), cancel).await? {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("__CANCELLED__".to_string());
        }
        let chunk = chunk_res.map_err(|e| format!("Error leyendo stream API: {e}"))?;
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut sse_buf, piece)?;
            if !piece.ends_with(b"\n") { continue; }
            let raw = std::mem::take(&mut sse_buf);
            let line = std::str::from_utf8(&raw).map_err(|_| "Invalid UTF-8 in cloud SSE stream")?.trim();

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() { continue; }
            if data == "[DONE]" { received_done = true; break 'stream; }
            let parsed = serde_json::from_str::<Value>(data).map_err(|_| "Invalid JSON in cloud SSE event")?;
            if parsed.get("error").is_some_and(|e| !e.is_null()) {
                return Err("Cloud provider returned a streaming error".into());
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
                                charge_cloud_output(&mut generated_bytes, id.len())?;
                                entry.id = id.to_string();
                            }
                        }
                        if let Some(func) = tc.get("function") {
                            if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                                charge_cloud_output(&mut generated_bytes, name.len())?;
                                entry.function.name.push_str(name);
                            }
                            if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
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
    if (finish_reason.as_deref() == Some("tool_calls")) != !tool_calls_map.is_empty() {
        return Err("Cloud stream returned incomplete tool calls".into());
    }
    Ok(ChatResponse {
        tokens_per_second: None, prefill_ms: None, generation_ms: None, prompt_tokens: None,
        content: full_content,
        tool_calls: tool_calls_map.into_values().collect(),
        finish_reason,
    })
}

fn build_anthropic_messages(messages: &[ChatMessage]) -> (String, Vec<Value>) {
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
                    if let Ok(bytes) = fs::read(img_path) {
                        let mime = if img_path.to_lowercase().ends_with(".jpg")
                            || img_path.to_lowercase().ends_with(".jpeg")
                        {
                            "image/jpeg"
                        } else if img_path.to_lowercase().ends_with(".webp") {
                            "image/webp"
                        } else {
                            "image/png"
                        };
                        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": mime,
                                "data": b64,
                            }
                        }));
                    }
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

    (system_parts.join("\n\n"), out)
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

    let (system_prompt, messages) = build_anthropic_messages(&request.messages);
    let mut max_tokens = request.max_tokens.filter(|&v| v > 0).unwrap_or(8192);

    let thinking_budget = request.reasoning_effort.as_deref().and_then(|eff| {
        match eff.trim().to_ascii_lowercase().as_str() {
            "low" => Some(1024u32),
            "medium" => Some(4096u32),
            "high" => Some(10240u32),
            _ => None,
        }
    });

    if let Some(budget) = thinking_budget {
        if max_tokens <= budget {
            max_tokens = budget + 4096;
        }
    }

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
        .map_err(|e| format!("Error creando cliente HTTP: {e}"))?;

    let resp = cloud_wait(client
        .post(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body)
        .send(), cancel).await?
        .map_err(|e| format!("Error conectando con Anthropic ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = cloud_wait(tokio::time::timeout(Duration::from_secs(5),
            cloud_error_body(resp)), cancel).await?
            .unwrap_or_else(|_| "Error response body timed out".into());
        return Err(format!("Anthropic API error {status} ({model_id}): {text}"));
    }

    let mut stream = resp.bytes_stream();
    let mut sse_buf = Vec::new();
    let mut full_content = String::new();
    let mut generated_bytes = 0usize;
    let mut finish_reason: Option<String> = None;
    let mut tool_calls_map: BTreeMap<usize, ToolCall> = BTreeMap::new();

    let mut received_stop = false;
    let mut open_tool_blocks = std::collections::HashSet::new();
    'stream: while let Some(chunk_res) = cloud_wait(stream.next(), cancel).await? {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("__CANCELLED__".to_string());
        }
        let chunk = chunk_res.map_err(|e| format!("Error leyendo stream Anthropic: {e}"))?;
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut sse_buf, piece)?;
            if !piece.ends_with(b"\n") { continue; }
            let raw = std::mem::take(&mut sse_buf);
            let line = std::str::from_utf8(&raw).map_err(|_| "Invalid UTF-8 in cloud SSE stream")?.trim();

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() {
                continue;
            }
            let parsed = serde_json::from_str::<Value>(data).map_err(|_| "Invalid JSON in Anthropic SSE event")?;
            let ev_type = parsed.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match ev_type {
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
                "message_stop" => { received_stop = true; break 'stream; }
                "message_delta" => {
                    if let Some(sr) = parsed
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(|v| v.as_str())
                    {
                        finish_reason = Some(sr.to_string());
                    }
                }
                "error" => {
                    let msg = parsed
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Error desconocido de Anthropic");
                    return Err(format!("Anthropic stream error: {msg}"));
                }
                _ => {}
            }
        }
    }

    if !received_stop || finish_reason.is_none() || !open_tool_blocks.is_empty()
        || ((finish_reason.as_deref() == Some("tool_use")) != !tool_calls_map.is_empty()) {
        return Err("Anthropic stream ended before completion".into());
    }
    for tc in tool_calls_map.values_mut() {
        if tc.function.arguments.trim().is_empty() {
            tc.function.arguments = "{}".to_string();
        }
    }

    Ok(ChatResponse {
        tokens_per_second: None, prefill_ms: None, generation_ms: None, prompt_tokens: None,
        content: full_content,
        tool_calls: tool_calls_map.into_values().collect(),
        finish_reason,
    })
}

const MAX_GENERATED_IMAGE: usize = 32 * 1024 * 1024;
const MAX_IMAGE_JSON: usize = 48 * 1024 * 1024;

async fn bounded_image_body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|length| length > limit as u64) {
        return Err("Image API response exceeds size limit".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Failed reading image response")? {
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
    if url.origin() != base.origin() || !url.username().is_empty()
        || url.password().is_some() || url.fragment().is_some() {
        return Err("Generated image URL must use the configured provider origin; request base64 output instead".into());
    }
    Ok(url)
}

fn generated_image_extension(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        Ok("png")
    } else if bytes.len() >= 4 && bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.ends_with(&[0xff, 0xd9]) {
        Ok("jpg")
    } else if bytes.len() >= 16 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Ok("webp")
    } else {
        Err("Generated image is not a supported PNG, JPEG or WebP payload".into())
    }
}

pub async fn generate_image_cloud(
    prompt: &str,
    size: &str,
    model_opt: Option<&str>,
    out_dir: &Path,
) -> Result<String, String> {
    let providers = load_cloud_providers();
    let provider = providers
        .into_iter()
        .find(|p| {
            p.enabled
                && !p.id.eq_ignore_ascii_case("anthropic")
                && validate_provider_url(&p.base_url).is_ok_and(|url|
                    !p.api_key.trim().is_empty() || is_loopback_provider(&url))
        })
        .ok_or_else(|| {
            "No enabled OpenAI-compatible image provider found. Configure OpenAI or a local image endpoint in Settings -> APIs / Cloud.".to_string()
        })?;

    let base = validate_provider_url(&provider.base_url)?;
    let api_key = provider_api_key(&provider)?;
    let url = format!("{}/images/generations", provider.base_url.trim().trim_end_matches('/'));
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
        let text = tokio::time::timeout(Duration::from_secs(5), cloud_error_body(resp))
            .await.unwrap_or_else(|_| "Error response body timed out".into());
        return Err(format!("Image API error {status}: {text}"));
    }

    let raw = bounded_image_body(resp, MAX_IMAGE_JSON).await?;
    let payload: Value = serde_json::from_slice(&raw)
        .map_err(|_| "Invalid image API JSON")?;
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
        let response = client.get(download_url).send().await
            .map_err(|_| "Failed downloading generated image")?;
        if !response.status().is_success() {
            return Err(format!("Generated image download returned HTTP {}", response.status()));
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
    let mut temporary = tempfile::Builder::new().prefix("img-")
        .suffix(&format!(".{extension}")).tempfile_in(out_dir).map_err(|e| e.to_string())?;
    temporary.write_all(&bytes).map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    let (_, dest) = temporary.keep().map_err(|e| format!("Failed saving generated image: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn generated_image_downloads_cannot_change_origin() {
        let base = validate_provider_url("https://example.com/v1").unwrap();
        assert!(validate_image_url(&base, "https://example.com/image.png?signature=test").is_ok());
        for url in ["https://other.example/img.png", "http://example.com/image.png",
            "http://127.0.0.1/private", "https://example.com:444/image.png",
            "https://user@example.com/image.png", "file:///tmp/image.png"] {
            assert!(validate_image_url(&base, url).is_err());
        }
    }

    #[test]
    fn generated_image_extension_rejects_non_image_payloads() {
        let mut png = vec![0; 33];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        assert_eq!(generated_image_extension(&png).unwrap(), "png");
        assert_eq!(generated_image_extension(&[0xff, 0xd8, 0xff, 0xff, 0xd9]).unwrap(), "jpg");
        assert!(generated_image_extension(b"<html>error</html>").is_err());
        assert!(generated_image_extension(b"<svg/>").is_err());
        assert!(generated_image_extension(b"").is_err());
    }

    #[test]
    fn provider_url_validation_uses_host_and_requires_remote_tls() {
        for local in ["http://localhost:11434/v1", "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1", "http://127.0.0.2/v1"] {
            assert!(is_loopback_provider(&validate_provider_url(local).unwrap()));
        }
        for remote in ["https://localhost.example.com/v1", "https://example.com/localhost",
            "https://example.com/127.0.0.1", "https://api.openai.com/v1"] {
            assert!(!is_loopback_provider(&validate_provider_url(remote).unwrap()));
        }
        for invalid in ["http://example.com/v1", "http://192.168.1.2/v1",
            "http://localhost.example.com/v1", "https://user:pass@example.com/v1",
            "https://example.com/v1?key=secret", "https://example.com/v1#fragment",
            "file:///etc/passwd", "ftp://localhost/v1"] {
            assert!(validate_provider_url(invalid).is_err(), "accepted {invalid}");
        }
    }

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

    #[cfg(windows)]
    #[test]
    fn windows_dpapi_credentials_roundtrip_and_bind_to_endpoint() {
        let mut providers = default_providers();
        providers[0].api_key = "test-credential".into();
        assert!(protect_windows_credentials(&mut providers).unwrap());
        assert!(providers[0].api_key.starts_with(DPAPI_PREFIX));
        assert!(!providers[0].api_key.contains("test-credential"));
        assert_eq!(provider_api_key(&providers[0]).unwrap(), "test-credential");
        assert!(!protect_windows_credentials(&mut providers).unwrap());
        providers[0].base_url = "https://other.example/v1".into();
        assert!(provider_api_key(&providers[0]).is_err());
    }

    #[test]
    fn masked_credentials_cannot_be_transferred_to_another_endpoint() {
        let mut saved = default_providers().remove(0);
        saved.api_key = "private-test-key".into();
        let mut submitted = saved.clone();
        submitted.api_key = STORED_API_KEY.into();
        submitted.models.push("new-model".into());
        let resolved = resolve_stored_credential(&submitted, &[saved.clone()]).unwrap();
        assert_eq!(resolved.api_key, saved.api_key);
        assert_eq!(resolved.models, submitted.models);
        submitted.base_url = "https://different.example/v1".into();
        assert!(resolve_stored_credential(&submitted, &[saved.clone()]).is_err());
        submitted.base_url = saved.base_url.clone();
        submitted.kind = "anthropic".into();
        assert!(resolve_stored_credential(&submitted, &[saved.clone()]).is_err());
        submitted.api_key.clear();
        assert!(resolve_stored_credential(&submitted, &[saved]).unwrap().api_key.is_empty());
    }

    #[test]
    fn provider_debug_does_not_expose_credentials() {
        let mut provider = default_providers().remove(0);
        provider.api_key = "test-private-key".into();
        provider.base_url = "https://user:secret@example.com".into();
        let output = format!("{provider:?}");
        assert!(!output.contains("test-private-key"));
        assert!(!output.contains("user:secret"));
        assert!(output.contains("[REDACTED]"));
    }

    #[cfg(unix)]
    #[test]
    fn provider_credentials_are_private_and_linked_files_are_rejected() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let providers = default_providers();
        save_cloud_providers_to(&path, &providers).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_provider_config(&path).is_ok());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let alias = dir.path().join("alias.json");
        symlink(&path, &alias).unwrap();
        assert!(read_provider_config(&alias).is_err());
        assert!(save_cloud_providers_to(&alias, &providers).is_err());
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&path, &alias).unwrap();
        assert!(read_provider_config(&path).is_err());
        assert!(save_cloud_providers_to(&path, &providers).is_err());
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
        assert_eq!(loaded[0].api_key, "${OPENAI_API_KEY}");
        let _ = fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod cloud_stream_limits_tests {
    use super::*;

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
        let result = tokio::time::timeout(Duration::from_secs(2),
            cloud_wait(std::future::pending::<()>(), Some(&flag))).await.unwrap();
        assert_eq!(result.unwrap_err(), "__CANCELLED__");
    }
}
