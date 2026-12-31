use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

// Discovery-only cache. Runtime validation and memory estimation still read
// the current GGUF metadata directly.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct ArchitectureFingerprint {
    pub(super) len: u64,
    pub(super) modified: std::time::SystemTime,
    #[cfg(unix)]
    pub(super) identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    pub(super) created: std::time::SystemTime,
}

pub(super) fn architecture_fingerprint(path: &Path) -> Option<ArchitectureFingerprint> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(ArchitectureFingerprint {
        len: metadata.len(),
        modified: metadata.modified().ok()?,
        #[cfg(unix)]
        identity: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
        #[cfg(windows)]
        created: metadata.created().ok()?,
    })
}

pub(super) struct CachedArchitecture {
    pub(super) fingerprint: ArchitectureFingerprint,
    pub(super) architecture: String,
    pub(super) checked_at: std::time::Instant,
}

pub(super) static ARCHITECTURE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<HashMap<PathBuf, CachedArchitecture>>,
> = std::sync::OnceLock::new();

pub(crate) fn gguf_architecture(path: &Path) -> Option<String> {
    const MAX_ENTRIES: usize = 256;
    const TTL: std::time::Duration = std::time::Duration::from_secs(60);
    let path = fs::canonicalize(path).ok()?;
    let before = architecture_fingerprint(&path)?;
    let cache = ARCHITECTURE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut entries) = cache.lock() {
        if let Some(entry) = entries.get(&path) {
            if entry.fingerprint == before && entry.checked_at.elapsed() < TTL {
                return Some(entry.architecture.clone());
            }
        }
        entries.remove(&path);
    }
    // Never hold the cache lock during file I/O or cache unsuccessful parses.
    let architecture = gguf_metadata::read_metadata(&path)?.architecture;
    if architecture_fingerprint(&path)? != before {
        return None;
    }
    if let Ok(mut entries) = cache.lock() {
        entries.retain(|_, entry| entry.checked_at.elapsed() < TTL);
        if entries.len() >= MAX_ENTRIES && !entries.contains_key(&path) {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.checked_at)
                .map(|(key, _)| key.clone())
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(
            path,
            CachedArchitecture {
                fingerprint: before,
                architecture: architecture.clone(),
                checked_at: std::time::Instant::now(),
            },
        );
    }
    Some(architecture)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Images for models that see: local paths, or the picture itself as `keep_image` returns it.
    #[serde(skip)]
    pub image_paths: Vec<String>,
    /// What the model reasoned before this message of its own.
    #[serde(skip)]
    pub reasoning: Option<Reasoning>,
}

/// What a model reasoned, as its provider wants it back while the work goes on. Without it the
/// model starts thinking from nothing after every tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct Reasoning {
    /// Only this model can use it.
    pub model: String,
    pub kind: ReasoningKind,
    pub value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningKind {
    /// The `reasoning_content` text of an OpenAI-style message.
    Text,
    /// The `reasoning_details` of OpenRouter.
    Details,
    /// Every block of a Claude message, in its order: the API checks that they are untouched.
    Blocks,
    /// The reasoning items of the Responses API that go before the message.
    Items,
}

impl Reasoning {
    /// The value, if it is of this kind and `model` wrote it.
    pub fn for_model(&self, model: &str, kind: ReasoningKind) -> Option<&Value> {
        (self.kind == kind && self.model == model).then_some(&self.value)
    }

    /// Bytes it adds to a request, besides the text and the calls of its message.
    pub fn bytes(&self) -> usize {
        fn texts(value: &Value) -> usize {
            match value {
                Value::String(text) => text.len(),
                Value::Array(items) => items.iter().map(texts).sum(),
                Value::Object(fields) => fields.values().map(texts).sum(),
                _ => 0,
            }
        }
        match (self.kind, &self.value) {
            (ReasoningKind::Blocks, Value::Array(blocks)) => blocks
                .iter()
                .filter(|block| !matches!(block["type"].as_str(), Some("text" | "tool_use")))
                .map(texts)
                .sum(),
            (_, value) => texts(value),
        }
    }
}

const KEPT_IMAGE: &str = "data:image;base64,";

/// The picture as it is now. A screenshot is written over the one before, and the messages are built
/// again for every request: by path, a conversation would show the last screenshot many times.
pub(crate) fn keep_image(path: &str) -> String {
    match read_image_attachment(path) {
        Ok((_, bytes)) => {
            KEPT_IMAGE.to_string() + &base64::engine::general_purpose::STANDARD.encode(bytes)
        }
        Err(_) => path.to_string(),
    }
}

#[test]
fn a_kept_image_does_not_change_with_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("screenshot.png");
    let name = path.to_str().unwrap();
    fs::write(&path, b"GIF89a first").unwrap();
    let kept = keep_image(name);
    fs::write(&path, b"GIF89a second").unwrap();
    assert_eq!(
        read_image_attachment(&kept).unwrap(),
        ("image/gif", b"GIF89a first".to_vec())
    );
    assert_eq!(read_image_attachment(name).unwrap().1, b"GIF89a second");
    let missing = dir.path().join("none.png");
    assert_eq!(
        keep_image(missing.to_str().unwrap()),
        missing.to_str().unwrap()
    );
}

#[test]
pub(super) fn image_attachment_uses_bytes_and_reports_missing_or_unsupported_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attachment.png");
    let name = path.to_str().unwrap();
    assert!(read_image_attachment(name).is_err());
    fs::write(&path, b"GIF89a").unwrap();
    assert_eq!(read_image_attachment(name).unwrap().0, "image/gif");
    fs::write(&path, b"BM").unwrap();
    assert!(read_image_attachment(name).is_err());
}

pub(super) fn read_image_attachment(path: &str) -> Result<(&'static str, Vec<u8>), String> {
    use std::io::Read;
    const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
    let mut bytes = Vec::new();
    if let Some(kept) = path.strip_prefix(KEPT_IMAGE) {
        bytes = base64::engine::general_purpose::STANDARD
            .decode(kept)
            .map_err(|err| format!("Could not read a kept image: {err}"))?;
    } else {
        fs::File::open(path)
            .and_then(|file| file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|err| format!("Could not read the image {path}: {err}"))?;
    }
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!("The image {path} is larger than 20 MiB."));
    }
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else {
        return Err(format!(
            "Unsupported image format in {path}. Use PNG, JPEG, WebP or GIF."
        ));
    };
    Ok((mime, bytes))
}

impl ChatMessage {
    /// A message that is only text.
    pub fn text(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
            reasoning: None,
        }
    }

    /// What a model answered, to go on from it.
    pub fn answer(response: &ChatResponse, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: (!response.content.is_empty()).then(|| response.content.clone()),
            tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
            tool_call_id: None,
            image_paths: Vec::new(),
            reasoning: response.reasoning.clone(),
        }
    }

    pub fn to_openai_json(&self) -> Result<Value, String> {
        let mut obj = serde_json::Map::new();
        obj.insert("role".into(), json!(self.role));

        if !self.image_paths.is_empty() {
            let mut parts = Vec::new();
            if let Some(ref txt) = self.content {
                parts.push(json!({ "type": "text", "text": txt }));
            }
            for img_path in &self.image_paths {
                let (mime, bytes) = read_image_attachment(img_path)?;
                let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{b64}") }
                }));
            }
            obj.insert("content".into(), Value::Array(parts));
        } else if let Some(ref txt) = self.content {
            obj.insert("content".into(), json!(txt));
        }

        if let Some(ref tcs) = self.tool_calls {
            obj.insert("tool_calls".into(), json!(tcs));
        }
        if let Some(ref id) = self.tool_call_id {
            obj.insert("tool_call_id".into(), json!(id));
        }
        Ok(Value::Object(obj))
    }
}

pub fn resolve_image_path(workspace: &str, raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() && p.exists() {
        return Some(trimmed.to_string());
    }
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().ok()?
    } else {
        Path::new(workspace).to_path_buf()
    };
    let joined = base.join(p);
    if joined.exists() {
        Some(joined.to_string_lossy().to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

/// Start of the error for a tool call whose arguments break its schema. Nothing from that
/// response ran, and the model can correct the call, so the agent retries instead of failing.
pub const INVALID_TOOL_ARGUMENTS: &str = "Invalid tool arguments";

// Validate the complete batch before any tool call can reach an executor.
pub(crate) fn validate_response_tools(calls: &[ToolCall], offered: &[Value]) -> Result<(), String> {
    if calls.len() > 64 {
        return Err("Too many tool calls in one response".into());
    }
    let mut ids = std::collections::HashSet::new();
    for call in calls {
        if call.call_type != "function"
            || call.id.trim().is_empty()
            || !ids.insert(call.id.as_str())
        {
            return Err("Invalid or duplicate tool call identifier/type".into());
        }
        let definition = offered
            .iter()
            .find(|tool| {
                tool.get("type").and_then(Value::as_str) == Some("function")
                    && tool.pointer("/function/name").and_then(Value::as_str)
                        == Some(call.function.name.as_str())
            })
            .ok_or_else(|| llama_cpp::unadvertised_tool_error(&call.function.name))?;
        if call.function.name.is_empty() {
            return Err("Empty tool function name".into());
        }
        let invalid = |reason: &str| {
            format!(
                "{INVALID_TOOL_ARGUMENTS} for '{}': {reason}",
                call.function.name
            )
        };
        let arguments: Value = serde_json::from_str(&call.function.arguments)
            .map_err(|_| invalid("the arguments are not valid JSON"))?;
        if !arguments.is_object() {
            return Err(invalid("the arguments must be a JSON object"));
        }
        if let Some(schema) = definition.pointer("/function/parameters") {
            let mut budget = 100_000usize;
            validate_tool_schema(schema, &arguments, 0, &mut budget)
                .map_err(|reason| invalid(&reason))?;
        }
    }
    Ok(())
}

// Bounded, offline JSON Schema subset. Unknown keywords (including $ref,
// patternProperties and conditional schemas) are not evaluated here.
pub(super) fn validate_tool_schema(
    schema: &Value,
    value: &Value,
    depth: usize,
    budget: &mut usize,
) -> Result<(), String> {
    if depth > 48 || *budget == 0 {
        *budget = 0;
        return Err("Tool schema validation complexity limit exceeded".into());
    }
    *budget -= 1;
    if let Some(allowed) = schema.as_bool() {
        return if allowed {
            Ok(())
        } else {
            Err("Tool schema rejects this value".into())
        };
    }
    if !schema.is_object() {
        return Err("Invalid tool schema".into());
    }
    let matches_type = |kind: &str| match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "null" => value.is_null(),
        _ => false,
    };
    let valid_type = match schema.get("type") {
        Some(Value::String(kind)) => matches_type(kind),
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).any(matches_type),
        Some(_) => false,
        None => true,
    };
    if !valid_type {
        return Err("Invalid tool argument type".into());
    }
    if schema
        .get("const")
        .is_some_and(|expected| expected != value)
        || schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| !values.contains(value))
    {
        let allowed = schema
            .get("enum")
            .and_then(Value::as_array)
            .cloned()
            .or_else(|| schema.get("const").map(|value| vec![value.clone()]))
            .unwrap_or_default();
        return Err(format!(
            "Tool argument violates const or enum: got {}, allowed {}",
            value.to_string().chars().take(80).collect::<String>(),
            Value::Array(allowed)
        ));
    }
    let check_count = |count: usize, minimum: &str, maximum: &str| -> Result<(), String> {
        let count = count as u64;
        if schema
            .get(minimum)
            .and_then(Value::as_u64)
            .is_some_and(|min| count < min)
            || schema
                .get(maximum)
                .and_then(Value::as_u64)
                .is_some_and(|max| count > max)
        {
            return Err("Tool argument violates size constraint".into());
        }
        Ok(())
    };
    if let Some(object) = value.as_object() {
        check_count(object.len(), "minProperties", "maxProperties")?;
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("Missing required tool argument: {name}"));
                }
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (name, item) in object {
            if let Some(property) = properties.and_then(|props| props.get(name)) {
                validate_tool_schema(property, item, depth + 1, budget)?;
            } else if schema.get("patternProperties").is_none() {
                if let Some(additional) = schema.get("additionalProperties") {
                    validate_tool_schema(additional, item, depth + 1, budget)?;
                }
            }
        }
    }
    if let Some(array) = value.as_array() {
        check_count(array.len(), "minItems", "maxItems")?;
        let prefix = schema.get("prefixItems").and_then(Value::as_array);
        for (index, item) in array.iter().enumerate() {
            if let Some(rule) = prefix.and_then(|rules| rules.get(index)) {
                validate_tool_schema(rule, item, depth + 1, budget)?;
            } else if let Some(items) = schema.get("items") {
                if let Some(tuple) = items.as_array() {
                    if let Some(rule) = tuple.get(index).or_else(|| schema.get("additionalItems")) {
                        validate_tool_schema(rule, item, depth + 1, budget)?;
                    }
                } else {
                    validate_tool_schema(items, item, depth + 1, budget)?;
                }
            }
        }
    }
    if let Some(string) = value.as_str() {
        check_count(string.chars().count(), "minLength", "maxLength")?;
    }
    if let Some(number) = value.as_f64() {
        if schema
            .get("minimum")
            .and_then(Value::as_f64)
            .is_some_and(|min| number < min)
            || schema
                .get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|max| number > max)
            || schema
                .get("exclusiveMinimum")
                .and_then(Value::as_f64)
                .is_some_and(|min| number <= min)
            || schema
                .get("exclusiveMaximum")
                .and_then(Value::as_f64)
                .is_some_and(|max| number >= max)
        {
            return Err("Tool argument violates numeric bounds".into());
        }
    }
    // Share the visit budget across every combinator branch. A failed branch
    // must not hide budget exhaustion.
    for keyword in ["allOf", "anyOf", "oneOf"] {
        if let Some(rules) = schema.get(keyword).and_then(Value::as_array) {
            let mut matches = 0usize;
            for rule in rules {
                if validate_tool_schema(rule, value, depth + 1, budget).is_ok() {
                    matches += 1;
                }
                if *budget == 0 || depth + 1 > 48 {
                    return Err("Tool schema validation complexity limit exceeded".into());
                }
            }
            let valid = match keyword {
                "allOf" => matches == rules.len(),
                "anyOf" => matches > 0,
                _ => matches == 1,
            };
            if !valid {
                return Err(format!("Tool argument violates {keyword}"));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelLoadConfig {
    pub binary_path: String,
    pub model_path: String,
    pub mmproj_path: Option<String>,
    pub context_size: u32,
    pub gpu_layers: i32,
    pub flash_attn: bool,
    pub cache_type_k: String,
    pub cache_type_v: String,
    pub batch_size: u32,
    pub ubatch_size: u32,
    pub threads: u32,
    pub mlock: bool,
    pub no_mmap: bool,
    /// Never start native MTP speculative decoding, even when the model and runtime allow it.
    pub disable_mtp: bool,
    /// Memory (MiB) automatic GPU fitting leaves free; 0 keeps the automatic margin.
    pub gpu_margin_mb: u32,
    pub extra_args: String,
}

pub(super) fn default_cache_type() -> String {
    "f16".to_string()
}
pub(super) fn default_true() -> bool {
    true
}
pub(crate) const GPU_LAYERS_AUTO: i32 = -2;
pub(super) fn default_gpu_layers() -> i32 {
    GPU_LAYERS_AUTO
}
pub(super) fn default_batch_size() -> u32 {
    2048
}
pub(super) fn default_ubatch_size() -> u32 {
    512
}
pub(super) fn default_temp() -> f32 {
    0.2
}
pub(super) fn default_top_p() -> f32 {
    0.95
}
pub(super) fn default_min_p() -> f32 {
    0.05
}
pub(super) fn default_repeat_penalty() -> f32 {
    1.05
}
pub(super) fn default_max_tokens() -> u32 {
    0
}
pub(super) fn default_seed() -> i64 {
    -1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelTuningProfile {
    #[serde(default)]
    pub agent_parallelism: u32, // 0 selects automatic context allocation.
    #[serde(default)]
    pub context_size: u32,
    #[serde(default)]
    pub compact_at_tokens: u32,
    #[serde(default = "default_cache_type")]
    pub cache_type_k: String,
    #[serde(default = "default_cache_type")]
    pub cache_type_v: String,
    #[serde(default = "default_true")]
    pub flash_attn: bool,
    #[serde(default = "default_gpu_layers")]
    pub gpu_layers: i32,
    #[serde(default = "default_batch_size")]
    pub batch_size: u32,
    #[serde(default = "default_ubatch_size")]
    pub ubatch_size: u32,
    #[serde(default)]
    pub threads: u32,
    #[serde(default)]
    pub mlock: bool,
    #[serde(default)]
    pub no_mmap: bool,
    #[serde(default)]
    pub disable_mtp: bool,
    #[serde(default)]
    pub gpu_margin_mb: u32,
    #[serde(default)]
    pub extra_args: String,
    #[serde(default = "default_temp")]
    pub temperature: f32,
    #[serde(default = "default_top_p")]
    pub top_p: f32,
    #[serde(default = "default_min_p")]
    pub min_p: f32,
    #[serde(default = "default_repeat_penalty")]
    pub repeat_penalty: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_seed")]
    pub seed: i64,
    #[serde(default)]
    pub mmproj_path: String,
    #[serde(default)]
    pub effective_context_size: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub auto_context_size: u32,
}

pub(super) fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Default for ModelTuningProfile {
    fn default() -> Self {
        Self {
            agent_parallelism: 0,
            context_size: 0,
            compact_at_tokens: 0,
            cache_type_k: default_cache_type(),
            cache_type_v: default_cache_type(),
            flash_attn: true,
            gpu_layers: default_gpu_layers(),
            batch_size: 2048,
            ubatch_size: 512,
            threads: 0,
            mlock: false,
            no_mmap: false,
            disable_mtp: false,
            gpu_margin_mb: 0,
            extra_args: String::new(),
            temperature: 0.2,
            top_p: 0.95,
            min_p: 0.05,
            repeat_penalty: 1.05,
            max_tokens: 0,
            seed: -1,
            mmproj_path: String::new(),
            effective_context_size: 0,
            auto_context_size: 0,
        }
    }
}
