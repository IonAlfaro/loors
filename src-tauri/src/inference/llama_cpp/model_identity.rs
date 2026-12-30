//! Making sure the server runs the model we asked for, and counting prompt tokens.

#[cfg(test)]
use super::local_api::{
    authenticate_local, build_local_client, local_api_key_file, runtime_random_token,
};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

// Tokenizer endpoints are auxiliary, not a reason to accept unbounded
// response bodies. An unavailable estimate falls back to an exclusive lease.
pub(super) const MAX_TOKENIZER_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_PROMPT_COUNTS: usize = 16;

// Both preflight and generation use precisely these template inputs. Sampling
// parameters and output limits do not participate in the rendered prompt.
pub(super) fn prompt_template_inputs(body: &Value) -> BTreeMap<&str, &Value> {
    [
        "model",
        "messages",
        "tools",
        "tool_choice",
        "chat_template_kwargs",
        "reasoning_effort",
        "reasoning_budget",
    ]
    .into_iter()
    .filter_map(|key| body.get(key).map(|value| (key, value)))
    .collect()
}

// Hash incrementally without storing prompt text or allocating a serialized
// copy of a potentially large conversation. Oversized requests skip counting.
pub(super) fn prompt_count_key(inputs: &BTreeMap<&str, &Value>) -> Option<[u8; 32]> {
    struct BoundedHash {
        digest: Sha256,
        remaining: usize,
    }
    impl std::io::Write for BoundedHash {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.remaining = self
                .remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("Prompt exceeds tokenizer request budget"))?;
            self.digest.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = BoundedHash {
        digest: Sha256::new(),
        remaining: MAX_TOKENIZER_JSON_BYTES,
    };
    serde_json::to_writer(&mut writer, inputs).ok()?;
    Some(writer.digest.finalize().into())
}

#[derive(Default)]
pub(super) struct PromptCountCache {
    pub(super) entries: VecDeque<([u8; 32], u32)>,
}
impl PromptCountCache {
    pub(super) fn get(&self, key: &[u8; 32]) -> Option<u32> {
        self.entries
            .iter()
            .find(|(digest, _)| digest == key)
            .map(|(_, tokens)| *tokens)
    }
    pub(super) fn insert(&mut self, key: [u8; 32], tokens: u32) {
        self.entries.retain(|(digest, _)| digest != &key);
        if self.entries.len() >= MAX_PROMPT_COUNTS {
            self.entries.pop_front();
        }
        self.entries.push_back((key, tokens));
    }
}

pub(super) fn runtime_reported_model_id<'a>(
    models: &'a Value,
    expected: &str,
    unique_alias: bool,
) -> Option<&'a str> {
    models
        .get("data")?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("id")?.as_str())
        .find(|id| {
            *id == expected
                || (!unique_alias
                    && Path::new(expected).file_name().and_then(|n| n.to_str()) == Some(*id))
        })
}

#[cfg(test)]
pub(super) fn runtime_model_matches(models: &Value, expected: &str, unique_alias: bool) -> bool {
    runtime_reported_model_id(models, expected, unique_alias).is_some()
}

#[cfg(test)]
#[test]
pub(super) fn local_authentication_is_per_runtime_and_not_in_url() {
    let (a, file) = local_api_key_file().unwrap();
    let b = runtime_random_token().unwrap();
    assert_eq!(a.len(), 64);
    assert_ne!(a, b);
    assert_eq!(std::fs::read_to_string(file.path()).unwrap().trim(), a);
    let req = authenticate_local(
        build_local_client()
            .unwrap()
            .get("http://127.0.0.1:12345/health"),
        Some(&a),
    )
    .build()
    .unwrap();
    assert_eq!(
        req.headers()
            .get(reqwest::header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {a}")
    );
    assert!(!req.url().as_str().contains(&a));
}

#[cfg(test)]
#[test]
pub(super) fn runtime_identity_requires_exact_alias_or_legacy_model_name() {
    let models = json!({"data":[{"id":"loors-a"}]});
    assert!(runtime_model_matches(&models, "loors-a", true));
    assert!(!runtime_model_matches(&models, "loors-b", true));
    assert!(!runtime_model_matches(&models, "/models/loors-a", true));
    assert!(runtime_model_matches(&models, "/models/loors-a", false));
    assert_eq!(
        runtime_reported_model_id(&models, "/models/loors-a", false),
        Some("loors-a")
    );
    assert!(!runtime_model_matches(
        &json!({"status":"ok"}),
        "loors-a",
        true
    ));
}
