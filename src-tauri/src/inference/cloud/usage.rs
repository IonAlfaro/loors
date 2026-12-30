//! What each cloud provider has been used for lately, so the composer can show it: tokens by
//! hour (the interface adds up "today" in the person's own time zone), the rate limits the
//! API reported on its last answer, and whether a plan limit was hit.
//!
//! A ChatGPT plan reports no remaining usage to apps, only an error once a limit is reached;
//! the APIs of OpenAI and Anthropic report their per-minute limits in response headers.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Hours of token counts kept per provider: enough for "today" in any time zone.
const HOURS_KEPT: usize = 48;

tokio::task_local! {
    /// The provider of the cloud call running in this task.
    static CURRENT_PROVIDER: String;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HourUsage {
    /// Start of the hour, in seconds since the Unix epoch.
    pub hour: u64,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RateLimits {
    pub requests_limit: Option<u64>,
    pub requests_remaining: Option<u64>,
    /// When the request budget is full again, as the provider wrote it ("6m0s", or a time).
    pub requests_reset: Option<String>,
    pub tokens_limit: Option<u64>,
    pub tokens_remaining: Option<u64>,
    pub tokens_reset: Option<String>,
    /// When these numbers were read, in milliseconds since the Unix epoch.
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LimitReached {
    pub message: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub provider_id: String,
    pub hours: Vec<HourUsage>,
    pub rate_limits: Option<RateLimits>,
    pub limit_reached: Option<LimitReached>,
}

type Store = Mutex<HashMap<String, ProviderUsage>>;

fn usage_path() -> PathBuf {
    crate::paths::loors_data_dir().join("provider_usage.json")
}

fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(|| {
        let loaded = std::fs::read(usage_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<ProviderUsage>>(&bytes).ok())
            .unwrap_or_default();
        Mutex::new(
            loaded
                .into_iter()
                .map(|usage| (usage.provider_id.clone(), usage))
                .collect(),
        )
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn save(map: &HashMap<String, ProviderUsage>) {
    let mut all: Vec<&ProviderUsage> = map.values().collect();
    all.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
    if let Ok(bytes) = serde_json::to_vec(&all) {
        let path = usage_path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn update(provider_id: &str, change: impl FnOnce(&mut ProviderUsage)) {
    let Ok(mut map) = store().lock() else {
        return;
    };
    let entry = map
        .entry(provider_id.to_string())
        .or_insert_with(|| ProviderUsage {
            provider_id: provider_id.to_string(),
            ..ProviderUsage::default()
        });
    change(entry);
    save(&map);
}

fn current_provider() -> Option<String> {
    CURRENT_PROVIDER.try_with(Clone::clone).ok()
}

/// Runs a cloud call with its provider known to the recorders below.
pub(crate) async fn with_provider<T>(
    provider_id: &str,
    call: impl std::future::Future<Output = T>,
) -> T {
    CURRENT_PROVIDER.scope(provider_id.to_string(), call).await
}

fn add_tokens(usage: &mut ProviderUsage, at_ms: u64, input: u64, output: u64) {
    let hour = at_ms / 1000 / 3600 * 3600;
    match usage.hours.iter_mut().find(|h| h.hour == hour) {
        Some(slot) => {
            slot.requests += 1;
            slot.input_tokens += input;
            slot.output_tokens += output;
        }
        None => usage.hours.push(HourUsage {
            hour,
            requests: 1,
            input_tokens: input,
            output_tokens: output,
        }),
    }
    usage.hours.sort_by_key(|h| h.hour);
    let excess = usage.hours.len().saturating_sub(HOURS_KEPT);
    usage.hours.drain(..excess);
}

/// One finished answer from the provider of the running call.
pub(crate) fn record_tokens(input: u64, output: u64) {
    let Some(provider) = current_provider() else {
        return;
    };
    let at = now_ms();
    update(&provider, |usage| {
        add_tokens(usage, at, input, output);
        // An answer came back, so whatever limit was hit is over.
        usage.limit_reached = None;
    });
}

fn header_u64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    let text = headers.get(name)?.to_str().ok()?.trim();
    text.parse::<u64>()
        .ok()
        .or_else(|| text.parse::<f64>().ok().map(|v| v.max(0.0) as u64))
}

fn header_text(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    let text = headers.get(name)?.to_str().ok()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The rate limits in a response's headers: OpenAI-style `x-ratelimit-*` or Anthropic's
/// `anthropic-ratelimit-*`. `None` when the provider sent neither.
pub(crate) fn rate_limits_from(headers: &reqwest::header::HeaderMap) -> Option<RateLimits> {
    let openai = |kind: &str, what: &str| format!("x-ratelimit-{what}-{kind}");
    let anthropic = |kind: &str, what: &str| format!("anthropic-ratelimit-{kind}-{what}");
    let pick_u64 = |kind: &str, what: &str| {
        header_u64(headers, &openai(kind, what))
            .or_else(|| header_u64(headers, &anthropic(kind, what)))
    };
    let pick_text = |kind: &str, what: &str| {
        header_text(headers, &openai(kind, what))
            .or_else(|| header_text(headers, &anthropic(kind, what)))
    };
    let limits = RateLimits {
        requests_limit: pick_u64("requests", "limit")
            .or_else(|| header_u64(headers, "x-ratelimit-limit")),
        requests_remaining: pick_u64("requests", "remaining")
            .or_else(|| header_u64(headers, "x-ratelimit-remaining")),
        requests_reset: pick_text("requests", "reset")
            .or_else(|| header_text(headers, "x-ratelimit-reset")),
        tokens_limit: pick_u64("tokens", "limit"),
        tokens_remaining: pick_u64("tokens", "remaining"),
        tokens_reset: pick_text("tokens", "reset"),
        read_at_ms: now_ms(),
    };
    let any = limits.requests_limit.is_some()
        || limits.requests_remaining.is_some()
        || limits.tokens_limit.is_some()
        || limits.tokens_remaining.is_some();
    any.then_some(limits)
}

/// The rate limits a provider reported on its answer to the running call.
pub(crate) fn record_rate_limits(headers: &reqwest::header::HeaderMap) {
    let (Some(provider), Some(limits)) = (current_provider(), rate_limits_from(headers)) else {
        return;
    };
    update(&provider, |usage| usage.rate_limits = Some(limits));
}

/// A usage limit that stopped a call to this provider.
pub(crate) fn record_limit_reached(provider_id: &str, message: &str) {
    let at = now_ms();
    update(provider_id, |usage| {
        usage.limit_reached = Some(LimitReached {
            message: message.to_string(),
            at_ms: at,
        });
    });
}

/// Whether a failed call's error is a usage or rate limit rather than another failure.
pub(crate) fn is_limit_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("plan limit")
        || lower.contains("usage_limit")
        || lower.contains("rate limit")
        || lower.contains(" 429")
        || lower.contains("quota")
}

/// Everything recorded, one entry per provider.
pub fn provider_usage() -> Vec<ProviderUsage> {
    let Ok(map) = store().lock() else {
        return Vec::new();
    };
    let mut all: Vec<ProviderUsage> = map.values().cloned().collect();
    all.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    #[test]
    fn tokens_are_added_up_by_hour_and_old_hours_are_dropped() {
        let mut usage = ProviderUsage::default();
        let hour = 3600 * 1000;
        add_tokens(&mut usage, 10 * hour + 5, 100, 10);
        add_tokens(&mut usage, 10 * hour + 900_000, 50, 5);
        add_tokens(&mut usage, 11 * hour, 1, 1);
        assert_eq!(usage.hours.len(), 2);
        assert_eq!(usage.hours[0].requests, 2);
        assert_eq!(usage.hours[0].input_tokens, 150);
        assert_eq!(usage.hours[0].output_tokens, 15);
        for h in 12..(12 + HOURS_KEPT as u64) {
            add_tokens(&mut usage, h * hour, 1, 1);
        }
        assert_eq!(usage.hours.len(), HOURS_KEPT);
        assert_eq!(usage.hours[0].hour, 12 * 3600);
    }

    #[test]
    fn openai_and_anthropic_rate_limit_headers_are_read() {
        let mut openai = HeaderMap::new();
        openai.insert(
            "x-ratelimit-limit-requests",
            HeaderValue::from_static("500"),
        );
        openai.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("499"),
        );
        openai.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("120ms"),
        );
        openai.insert(
            "x-ratelimit-limit-tokens",
            HeaderValue::from_static("30000"),
        );
        openai.insert(
            "x-ratelimit-remaining-tokens",
            HeaderValue::from_static("29000"),
        );
        let read = rate_limits_from(&openai).unwrap();
        assert_eq!(read.requests_limit, Some(500));
        assert_eq!(read.requests_remaining, Some(499));
        assert_eq!(read.requests_reset.as_deref(), Some("120ms"));
        assert_eq!(read.tokens_remaining, Some(29000));

        let mut anthropic = HeaderMap::new();
        anthropic.insert(
            "anthropic-ratelimit-requests-limit",
            HeaderValue::from_static("50"),
        );
        anthropic.insert(
            "anthropic-ratelimit-requests-remaining",
            HeaderValue::from_static("49"),
        );
        anthropic.insert(
            "anthropic-ratelimit-tokens-reset",
            HeaderValue::from_static("2026-12-13T10:00:30Z"),
        );
        let read = rate_limits_from(&anthropic).unwrap();
        assert_eq!(read.requests_limit, Some(50));
        assert_eq!(read.requests_remaining, Some(49));
        assert_eq!(read.tokens_reset.as_deref(), Some("2026-12-13T10:00:30Z"));

        assert!(rate_limits_from(&HeaderMap::new()).is_none());
    }

    #[test]
    fn limit_errors_are_told_apart_from_other_failures() {
        assert!(is_limit_error(
            "The ChatGPT plan limit for Loors has been reached"
        ));
        assert!(is_limit_error("API error 429 Too Many Requests (gpt-x)"));
        assert!(!is_limit_error("Could not connect to the API"));
    }

    #[tokio::test]
    async fn the_running_call_knows_its_provider() {
        assert_eq!(current_provider(), None);
        let seen = with_provider("demo", async { current_provider() }).await;
        assert_eq!(seen.as_deref(), Some("demo"));
    }
}
