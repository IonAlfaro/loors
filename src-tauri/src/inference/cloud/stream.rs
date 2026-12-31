//! Reading a provider's streamed answer, within limits and counting its use.

use super::credentials::resolve_provider_api_key;
use super::providers::{load_cloud_providers, CloudProviderConfig, CHATGPT_PLAN_KIND};
use super::responses::fetch_plan_models;
use crate::inference::{ModelError, ToolCall};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(super) const MAX_CLOUD_SSE_LINE: usize = 2 * 1024 * 1024;
pub(super) const MAX_CLOUD_OUTPUT: usize = 32 * 1024 * 1024;
pub(super) const MAX_CLOUD_TOOL_CALLS: usize = 64;

pub(super) async fn cloud_wait<T>(
    future: impl std::future::Future<Output = T>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, ModelError> {
    if let Some(flag) = cancel {
        let cancelled = async {
            while !flag.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            biased;
            _ = cancelled => Err(ModelError::Cancelled),
            output = future => Ok(output),
        }
    } else {
        Ok(future.await)
    }
}

pub(super) fn append_cloud_sse(buffer: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_CLOUD_SSE_LINE.saturating_sub(buffer.len()) {
        return Err("Cloud SSE line exceeds 2 MiB".into());
    }
    buffer.extend_from_slice(bytes);
    Ok(())
}

/// Reads a provider's event stream and hands the content of each `data:` line to `on_data`, until
/// it answers `true` or the stream ends. Says whether the stream ended in the middle of a line.
pub(super) async fn read_sse(
    response: reqwest::Response,
    cancel: Option<&Arc<AtomicBool>>,
    source: &str,
    mut on_data: impl FnMut(&str) -> Result<bool, ModelError>,
) -> Result<bool, ModelError> {
    let mut stream = response.bytes_stream();
    let mut line_buf = Vec::new();
    let mut received_bytes = 0usize;
    while let Some(chunk) = cloud_wait(stream.next(), cancel).await? {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(ModelError::Cancelled);
        }
        let chunk = chunk.map_err(|e| {
            ModelError::Unavailable(format!("Could not read the {source} stream: {e}"))
        })?;
        received_bytes = received_bytes
            .checked_add(chunk.len())
            .ok_or("Provider stream size overflow")?;
        if received_bytes > 32 * 1024 * 1024 {
            return Err("Provider stream exceeds size limit".into());
        }
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut line_buf, piece)?;
            if !piece.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut line_buf);
            let line = std::str::from_utf8(&raw)
                .map_err(|_| "Invalid UTF-8 in cloud SSE stream")?
                .trim();
            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if !data.is_empty() && on_data(data)? {
                return Ok(false);
            }
        }
    }
    Ok(!line_buf.is_empty())
}

/// Notes the tokens of a finished answer; when the provider does not say how many it wrote, they
/// are estimated from its length.
pub(super) fn record_stream_usage(
    base_url: &str,
    model_id: &str,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    generated_bytes: usize,
) {
    let is_local_endpoint = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "localhost" | "127.0.0.1" | "::1" | "[::1]"))
        })
        .unwrap_or(false);
    let cost_model = if is_local_endpoint { "local" } else { model_id };
    let prompt = prompt_tokens.unwrap_or(0);
    let completion = completion_tokens.unwrap_or_else(|| (generated_bytes as u64).div_ceil(4));
    super::super::record_inference_usage(cost_model, prompt, completion);
    super::usage::record_tokens(prompt, completion);
}

pub(super) fn charge_cloud_output(total: &mut usize, bytes: usize) -> Result<(), String> {
    if bytes > MAX_CLOUD_OUTPUT.saturating_sub(*total) {
        return Err("Cloud generated output exceeds 32 MiB".into());
    }
    *total += bytes;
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

pub(super) fn is_loopback_provider(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(|c| c == '[' || c == ']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(super) fn parsed_provider_url(raw: &str) -> Result<reqwest::Url, String> {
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

pub(super) fn provider_client(base_url: &str) -> Result<reqwest::ClientBuilder, String> {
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

pub(super) fn validate_provider_url(raw: &str) -> Result<bool, String> {
    Ok(is_loopback_provider(&parsed_provider_url(raw)?))
}

pub(super) fn default_provider_env_var(provider_id: &str) -> Option<&'static str> {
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

pub(super) async fn provider_api_key(provider: &CloudProviderConfig) -> Result<String, String> {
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

pub(super) fn validate_completed_tool_calls(
    calls: &BTreeMap<usize, ToolCall>,
) -> Result<(), ModelError> {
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
            return Err(ModelError::invalid_arguments(
                &call.function.name,
                "the arguments must be a JSON object",
            ));
        }
    }
    Ok(())
}

pub(super) async fn bounded_provider_json(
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
    if provider.kind == CHATGPT_PLAN_KIND {
        return fetch_plan_models().await;
    }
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
            "Enter your API key for '{}' before connecting.",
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
            "Error {status} while listing the models of '{}'",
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
    let mut windows = Vec::new();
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
        if let Some(tokens) = super::windows::listed_window(item) {
            windows.push((cleaned.to_string(), tokens));
        }
        if !ids.iter().any(|existing| existing == cleaned) {
            ids.push(cleaned.to_string());
        }
    }

    super::windows::remember_windows(&provider.id, &windows);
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

    if provider.kind == CHATGPT_PLAN_KIND {
        return Err("The ChatGPT plan cannot be used for embeddings; choose an embeddings model from another provider.".into());
    }
    if provider.kind == "anthropic" {
        return Err("Anthropic has no /embeddings endpoint; use OpenAI, Gemini, Mistral, Ollama, LM Studio or another compatible provider.".into());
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
        out.extend(super::super::embeddings::parse_embedding_response(
            &val,
            batch.len(),
        )?);
    }

    Ok(out)
}
