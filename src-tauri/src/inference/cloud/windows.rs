//! How much each cloud model can read at once: what its provider said, or else what is known of
//! its name. Without it nobody notices that a conversation is about to stop fitting.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

const MAX_REMEMBERED: usize = 2_000;

/// `provider::model` -> tokens, as the providers said. Kept on disk between runs.
static WINDOWS: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// Providers already asked in this run.
static ASKED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn windows_path() -> PathBuf {
    crate::paths::loors_data_dir().join("model-windows.json")
}

fn with_windows<T>(use_them: impl FnOnce(&mut HashMap<String, u32>) -> T) -> T {
    let mut windows = WINDOWS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use_them(windows.get_or_insert_with(|| {
        fs::read(windows_path())
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }))
}

/// Remembers the windows of some models of a provider. Failing to save them only means asking
/// again in another run.
pub(super) fn remember_windows(provider_id: &str, models: &[(String, u32)]) {
    with_windows(|windows| {
        if windows.len() + models.len() > MAX_REMEMBERED {
            windows.clear();
        }
        let mut changed = false;
        for (model, tokens) in models.iter().filter(|(_, tokens)| *tokens >= 1_000) {
            let key = format!("{provider_id}::{model}");
            changed |= windows.insert(key, *tokens) != Some(*tokens);
        }
        if changed {
            if let Ok(json) = serde_json::to_vec(windows) {
                let _ = fs::write(windows_path(), json);
            }
        }
    });
}

/// Remembers the window that a rejected request gave away.
pub(crate) fn learn_window(model_path: &str, tokens: u32) {
    if let Some((provider, model)) = parse_cloud_model(model_path) {
        remember_windows(&provider, &[(model, tokens)]);
    }
}

/// The window a provider gives for a model in its list; each one calls it differently.
pub(super) fn listed_window(item: &Value) -> Option<u32> {
    [
        "/context_length",
        "/context_window",
        "/max_context_length",
        "/max_input_tokens",
        "/max_model_len",
        "/inputTokenLimit",
        "/top_provider/context_length",
        "/limits/max_context_length",
    ]
    .iter()
    .find_map(|path| item.pointer(path).and_then(Value::as_u64))
    .and_then(|tokens| u32::try_from(tokens).ok())
    .filter(|&tokens| tokens >= 1_000)
}

/// What is known of a model by its name, on the low side when versions differ. 0 is unknown.
fn window_by_name(model_id: &str) -> u32 {
    let lower = model_id.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if let Some(version) = claude_version(name) {
        return if version >= (4, 6) {
            1_000_000
        } else {
            200_000
        };
    }
    const KNOWN: &[(&str, u32)] = &[
        ("gpt-oss", 131_072),
        ("gpt-5", 272_000),
        ("gpt-4.1", 1_000_000),
        ("gpt-4", 128_000),
        ("o1", 200_000),
        ("o3", 200_000),
        ("o4", 200_000),
        ("gemini", 1_000_000),
        ("deepseek", 128_000),
        ("grok-3", 131_072),
        ("grok", 256_000),
        ("glm", 128_000),
        ("kimi", 128_000),
        ("qwen", 128_000),
        ("mistral", 128_000),
        ("devstral", 128_000),
        ("codestral", 128_000),
        ("minimax", 200_000),
    ];
    KNOWN
        .iter()
        .find(|(family, _)| name.starts_with(family))
        .map_or(0, |(_, tokens)| *tokens)
}

/// Tokens a cloud model can read, 0 when nobody knows. A provider that never listed its models
/// here is asked once, without making the turn wait long.
pub(crate) async fn context_window(model_path: &str) -> u32 {
    let Some((provider_id, model_id)) = parse_cloud_model(model_path) else {
        return 0;
    };
    let key = format!("{provider_id}::{model_id}");
    let said = || with_windows(|windows| windows.get(&key).copied());
    if let Some(tokens) = said() {
        return tokens;
    }
    let by_name = window_by_name(&model_id);
    if by_name > 0 {
        return by_name;
    }
    let first_time = ASKED
        .lock()
        .is_ok_and(|mut asked| asked.insert(provider_id.clone()));
    if first_time {
        let ask = async {
            let provider = load_cloud_providers()
                .into_iter()
                .find(|provider| provider.id == provider_id)?;
            fetch_provider_models(&provider).await.ok()
        };
        let _ = tokio::time::timeout(Duration::from_secs(4), ask).await;
    }
    said().unwrap_or(0)
}

/// Whether a provider rejected a request because the conversation is too long.
pub(crate) fn is_context_overflow(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    let rejected = [
        "error 400",
        "error 413",
        "error 422",
        "request failed",
        "streaming error",
    ]
    .iter()
    .any(|start| lower.contains(start));
    rejected
        && [
            "prompt is too long",
            "context_length_exceeded",
            "context length",
            "context window",
            "context limit",
            "input is too long",
            "input token count",
            "too many tokens",
            "reduce the length",
            "maximum number of tokens",
        ]
        .iter()
        .any(|reason| lower.contains(reason))
}

/// The window that such an error mentions, if it does.
pub(crate) fn window_in_error(error: &str) -> Option<u32> {
    static LIMIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:maximum context length (?:is|of)|context (?:window|length|limit) (?:is|of)|limit (?:is|of)|allowed \(|>|up to)\s*([\d,]{4,})",
        )
        .expect("a valid pattern")
    });
    let found = LIMIT.captures(error)?;
    found[1].replace(',', "").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_give_their_window_and_unknown_ones_none() {
        for (name, tokens) in [
            ("claude-opus-5-6", 1_000_000),
            ("claude-haiku-4-5", 200_000),
            ("anthropic/claude-sonnet-4.6", 1_000_000),
            ("openai/gpt-5.1-codex", 272_000),
            ("gpt-4o-mini", 128_000),
            ("my-own-model", 0),
        ] {
            assert_eq!(window_by_name(name), tokens, "{name}");
        }
    }

    #[test]
    fn each_provider_names_the_window_its_way() {
        for item in [
            json!({"id": "a", "context_length": 65536}),
            json!({"id": "a", "context_window": 65536}),
            json!({"id": "a", "max_input_tokens": 65536}),
            json!({"id": "a", "top_provider": {"context_length": 65536}}),
        ] {
            assert_eq!(listed_window(&item), Some(65536));
        }
        assert_eq!(listed_window(&json!({"id": "a"})), None);
    }

    #[test]
    fn an_overflow_is_told_apart_and_gives_the_limit() {
        for (error, limit) in [
            ("Anthropic API error 400 Bad Request (claude-haiku-4-5): prompt is too long: 215000 tokens > 200000 maximum", Some(200_000)),
            ("API error 400 Bad Request (gpt-4o): This model's maximum context length is 128000 tokens. However, your messages resulted in 130000 tokens", Some(128_000)),
            ("API error 400 Bad Request (gemini): The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).", Some(1_048_576)),
            ("API error 400 Bad Request (x): please reduce the length of the messages", None),
        ] {
            assert!(is_context_overflow(error), "{error}");
            assert_eq!(window_in_error(error), limit, "{error}");
        }
        assert!(!is_context_overflow(
            "API error 400 Bad Request (x): unknown field"
        ));
        assert!(!is_context_overflow("Could not connect: context window"));
    }
}
