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

mod anthropic;
mod credentials;
mod image;
mod openai;
mod providers;
use self::anthropic::*;
pub(crate) use self::credentials::*;
pub use self::image::*;
use self::openai::*;
pub use self::providers::*;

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

#[cfg(test)]
mod tests;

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
mod credential_persistence_tests;

#[cfg(all(test, unix))]
mod provider_file_security_tests;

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
