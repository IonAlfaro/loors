//! Which provider failures are worth another attempt, how long to wait and what to fall back to.

use super::anthropic::stream_anthropic;
use super::chatgpt_auth::chatgpt_access_token;
use super::openai::stream_openai_compat;
use super::providers::{load_cloud_providers, CHATGPT_PLAN_KIND};
use super::responses::stream_chatgpt_plan;
use super::stream::{
    cloud_wait, is_loopback_provider, parse_cloud_model, parsed_provider_url, provider_api_key,
};
use crate::inference::{ChatMessage, ChatRequest, ChatResponse, ModelError};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// Seconds the provider asked us to wait.
pub(super) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// `LOORS_MODEL_FALLBACKS="cloud::a::big>cloud::b::backup>cloud::c::last;other>..."`: for each
/// model, the ones to try in order when it is rate limited or down.
pub(super) fn fallback_chain(spec: &str, model_path: &str) -> Vec<String> {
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

pub(super) const MAX_RATE_LIMIT_RETRIES: u32 = 2;
/// Tries of the same model when it fails before answering, before its fallbacks.
pub(super) const MAX_UNAVAILABLE_RETRIES: u32 = 2;
pub(super) const MAX_RATE_LIMIT_WAIT_SECS: u64 = 30;

/// Calls a cloud model. When it is rate limited the call waits (honouring `Retry-After`) and
/// tries again; when it is down, the models in `LOORS_MODEL_FALLBACKS` are tried in turn.
/// Nothing is retried once the first token has been delivered, so a caller never sees two answers.
pub async fn chat_stream_cloud<F>(
    model_path: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, ModelError>
where
    F: FnMut(bool, &str),
{
    let fallbacks = fallback_chain(
        &std::env::var("LOORS_MODEL_FALLBACKS").unwrap_or_default(),
        model_path,
    );
    let mut models = vec![model_path.to_string()];
    models.extend(fallbacks);
    let shown = parse_cloud_model(model_path)
        .map(|(provider, model)| format!("{provider}/{model}"))
        .unwrap_or_else(|| model_path.to_string());
    let _in_use = crate::inference::model_uses::begin(&shown, true, cancel);
    let mut last_err = ModelError::Failed(String::new());
    for (position, model) in models.iter().enumerate() {
        let mut rate_limit_retries = 0;
        let mut unavailable_retries = 0;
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
                        log::info!("Model fallback: '{model_path}' failed, answered by '{model}'.");
                    }
                    return Ok(response);
                }
                Err(err) => err,
            };
            if emitted {
                return Err(err);
            }
            // Anything that is not a passing failure (a bad request, a refused key, the user's
            // stop, the policy) is not hidden behind another model.
            let (tries, most, wait) = match &err {
                ModelError::RateLimited { retry_after, .. } => (
                    &mut rate_limit_retries,
                    MAX_RATE_LIMIT_RETRIES,
                    *retry_after,
                ),
                ModelError::Unavailable(_) => {
                    (&mut unavailable_retries, MAX_UNAVAILABLE_RETRIES, None)
                }
                _ => return Err(err),
            };
            if *tries >= most {
                last_err = err;
                break;
            }
            *tries += 1;
            let secs = wait
                .unwrap_or(1u64 << *tries)
                .clamp(1, MAX_RATE_LIMIT_WAIT_SECS);
            cloud_wait(tokio::time::sleep(Duration::from_secs(secs)), cancel).await?;
        }
    }
    Err(last_err)
}

pub(super) async fn chat_stream_cloud_once<F>(
    model_path: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    on_token: F,
) -> Result<ChatResponse, ModelError>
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
        return Err(format!("Provider '{}' has no Base URL configured.", provider.name).into());
    }

    let parsed_base = parsed_provider_url(&base_url)?;
    let plan = provider.kind == CHATGPT_PLAN_KIND;
    let api_key = if plan {
        chatgpt_access_token().await?
    } else {
        provider_api_key(&provider).await?
    };
    // The plan always goes to OpenAI, whatever base URL the entry holds.
    let is_local_url = !plan && is_loopback_provider(&parsed_base);
    if api_key.is_empty() && !is_local_url {
        return Err(format!(
            "Missing API key for '{}'. Configure it in Models -> APIs / Cloud.",
            provider.name
        )
        .into());
    }

    let offered = request.tools.clone();
    let mut request = request;
    let policy = crate::pii::PiiPolicy::from_env();
    let mut pii_map = crate::pii::TokenMap::default();
    let protect = policy.applies_to(&provider.id, is_local_url);
    if protect {
        // The reasoning goes back untouched or not at all, so it cannot be redacted.
        for message in &mut request.messages {
            message.reasoning = None;
        }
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
        let call = async {
            if plan {
                stream_chatgpt_plan(&api_key, &model_id, request, cancel, &mut restoring).await
            } else if provider.kind == "anthropic" {
                stream_anthropic(
                    &base_url,
                    &api_key,
                    &model_id,
                    request,
                    cancel,
                    &mut restoring,
                )
                .await
            } else {
                stream_openai_compat(
                    &base_url,
                    &api_key,
                    &model_id,
                    request,
                    cancel,
                    &mut restoring,
                )
                .await
            }
        };
        match super::usage::with_provider(&provider.id, call).await {
            Ok(response) => response,
            Err(error) => {
                if error.is_limit() {
                    super::usage::record_limit_reached(&provider.id, &error.to_string());
                }
                return Err(error);
            }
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
    super::super::validate_response_tools(&response.tool_calls, &offered)?;
    Ok(response)
}

/// Applies the personal-data policy to what is about to leave for a cloud provider.
pub(super) fn apply_pii_policy(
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
mod credential_redaction_tests {
    use crate::inference::cloud::providers::default_providers;
    #[test]
    fn debug_does_not_expose_api_key() {
        let mut provider = default_providers().remove(0);
        provider.api_key = "test-secret-not-for-logs".into();
        assert!(!format!("{provider:?}").contains(&provider.api_key));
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
            reasoning: None,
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
        assert_eq!(retry_after(&headers), Some(12));
        assert_eq!(retry_after(&reqwest::header::HeaderMap::new()), None);
    }
}
