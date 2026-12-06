pub mod cloud;
pub mod embeddings;
mod gguf_metadata;
pub mod llama_cpp;
pub mod reasoning_caps;

// Discovery-only cache. Runtime validation and memory estimation still read
// the current GGUF metadata directly.
#[derive(Clone, PartialEq, Eq)]
struct ArchitectureFingerprint {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: std::time::SystemTime,
}

fn architecture_fingerprint(path: &Path) -> Option<ArchitectureFingerprint> {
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

struct CachedArchitecture {
    fingerprint: ArchitectureFingerprint,
    architecture: String,
    checked_at: std::time::Instant,
}

static ARCHITECTURE_CACHE: std::sync::OnceLock<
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

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Optional local image paths (for multimodal VLM models with --mmproj)
    #[serde(skip)]
    pub image_paths: Vec<String>,
}

#[test]
fn image_attachment_uses_bytes_and_reports_missing_or_unsupported_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attachment.png");
    let name = path.to_str().unwrap();
    assert!(read_image_attachment(name).is_err());
    fs::write(&path, b"GIF89a").unwrap();
    assert_eq!(read_image_attachment(name).unwrap().0, "image/gif");
    fs::write(&path, b"BM").unwrap();
    assert!(read_image_attachment(name).is_err());
}

fn read_image_attachment(path: &str) -> Result<(&'static str, Vec<u8>), String> {
    use std::io::Read;
    const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("No se pudo leer la imagen {path}: {err}"))?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!("La imagen {path} supera 20 MiB."));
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
            "Formato de imagen incompatible en {path}. Usa PNG, JPEG, WebP o GIF."
        ));
    };
    Ok((mime, bytes))
}

impl ChatMessage {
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
        let arguments: Value = serde_json::from_str(&call.function.arguments)
            .map_err(|_| "Invalid JSON in tool arguments")?;
        if !arguments.is_object() {
            return Err("Tool arguments must be a JSON object".into());
        }
        if let Some(schema) = definition.pointer("/function/parameters") {
            let mut budget = 100_000usize;
            validate_tool_schema(schema, &arguments, 0, &mut budget)?;
        }
    }
    Ok(())
}

// Bounded, offline JSON Schema subset. Unknown keywords (including $ref,
// patternProperties and conditional schemas) are not evaluated here.
fn validate_tool_schema(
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
        return Err("Tool argument violates const or enum".into());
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
    pub extra_args: String,
}

fn default_cache_type() -> String {
    "f16".to_string()
}
fn default_true() -> bool {
    true
}
pub(crate) const GPU_LAYERS_AUTO: i32 = -2;
fn default_gpu_layers() -> i32 {
    GPU_LAYERS_AUTO
}
fn default_batch_size() -> u32 {
    2048
}
fn default_ubatch_size() -> u32 {
    512
}
fn default_temp() -> f32 {
    0.2
}
fn default_top_p() -> f32 {
    0.95
}
fn default_min_p() -> f32 {
    0.05
}
fn default_repeat_penalty() -> f32 {
    1.05
}
fn default_max_tokens() -> u32 {
    0
}
fn default_seed() -> i64 {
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

fn is_zero(value: &u32) -> bool {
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
            extra_args: String::new(),
            temperature: 0.2,
            top_p: 0.95,
            min_p: 0.05,
            repeat_penalty: 1.05,
            max_tokens: 6144,
            seed: -1,
            mmproj_path: String::new(),
            effective_context_size: 0,
            auto_context_size: 0,
        }
    }
}

pub fn profiles_file_path() -> PathBuf {
    crate::loors_data_dir().join("model_profiles.json")
}

pub fn model_key(model_path: &str) -> String {
    let trimmed = model_path.trim();
    if trimmed.is_empty() || cloud::is_cloud_model(trimmed) {
        return trimmed.to_owned();
    }
    let path = Path::new(trimmed);
    // All fragments of a logical GGUF share a profile. Keep the directory and
    // immutable revision in the identity, not just the basename.
    let first = match path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(crate::models::split_gguf_name)
    {
        Some((prefix, _, count)) => {
            let ext = path.extension().and_then(|n| n.to_str()).unwrap_or("gguf");
            path.with_file_name(format!("{prefix}-00001-of-{count:05}.{ext}"))
        }
        None => path.to_path_buf(),
    };
    let resolved = fs::canonicalize(&first).unwrap_or_else(|_| {
        if first.is_absolute() {
            first.clone()
        } else {
            std::env::current_dir()
                .map(|dir| dir.join(&first))
                .unwrap_or(first)
        }
    });
    let identity = resolved.to_string_lossy();
    #[cfg(windows)]
    let identity = identity.to_lowercase();
    format!("gguf-path::{identity}")
}

pub fn load_model_profile_from(path: &Path, model_path: &str) -> ModelTuningProfile {
    let key = model_key(model_path);
    let Ok(raw) = fs::read_to_string(path) else {
        return ModelTuningProfile::default();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, ModelTuningProfile>>(&raw) else {
        return ModelTuningProfile::default();
    };
    // Legacy basename-only entries are retained on disk but cannot safely be
    // associated with a particular repository/revision. Do not apply them implicitly.
    let mut profile = map.get(&key).cloned().unwrap_or_default();
    profile.agent_parallelism = profile.agent_parallelism.min(2);
    profile
}

// Serialize the complete read/modify/write transaction using a stable lock file.
fn lock_model_profiles(path: &Path) -> Result<fs::File, String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create profiles directory: {e}"))?;
    let name = path.file_name().ok_or("Invalid profiles filename")?;
    let mut lock_name = name.to_os_string();
    lock_name.push(".lock");
    let lock_path = parent.join(lock_name);
    match fs::symlink_metadata(&lock_path) {
        Ok(meta) if !meta.is_file() => return Err("Invalid profiles lock file".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("Cannot open profiles lock: {e}"))?;
    if !lock.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Invalid profiles lock handle".into());
    }
    // Fail promptly rather than block a Tauri command indefinitely.
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => {
            Err("Model profiles are being saved by another operation. Try again.".into())
        }
        Err(fs::TryLockError::Error(e)) => Err(format!("Cannot lock model profiles: {e}")),
    }
}

pub fn save_model_profile_to(
    path: &Path,
    model_path: &str,
    profile: &ModelTuningProfile,
) -> Result<(), String> {
    let key = model_key(model_path);
    if key.is_empty() {
        return Err("Empty model path when saving profile.".to_string());
    }
    if !cloud::is_cloud_model(model_path) {
        llama_cpp::validated_extra_args(&profile.extra_args)?;
    }
    let _lock = lock_model_profiles(path)?;
    let mut map: HashMap<String, ModelTuningProfile> = match fs::read_to_string(path) {
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| format!("Invalid model profiles JSON: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
        Err(e) => return Err(format!("Cannot read model profiles: {e}")),
    };
    let mut normalized = profile.clone();
    normalized.agent_parallelism = normalized.agent_parallelism.min(2);
    normalized.effective_context_size = 0;
    normalized.auto_context_size = 0;
    if normalized.cache_type_v != "f16" && !normalized.cache_type_v.trim().is_empty() {
        normalized.flash_attn = true;
    }
    map.insert(key, normalized);
    let json_str = serde_json::to_string_pretty(&map)
        .map_err(|e| format!("Error serializando perfiles de modelo: {e}"))?;
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(json_str.as_bytes())
        .map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path)
        .map_err(|e| format!("Error guardando model_profiles.json: {e}"))?;
    Ok(())
}

pub fn load_model_profile(model_path: &str) -> ModelTuningProfile {
    let mut prof = load_model_profile_from(&profiles_file_path(), model_path);
    if cloud::is_local_api_model(model_path) {
        prof.auto_context_size = cloud::DEFAULT_LOCAL_API_CONTEXT;
        prof.effective_context_size = cloud::local_api_context(None, prof.context_size);
        return prof;
    }
    if cloud::is_cloud_model(model_path) {
        prof.effective_context_size = prof.context_size;
        return prof;
    }
    prof.effective_context_size = if prof.context_size > 0 {
        prof.context_size
    } else if !model_path.trim().is_empty() {
        compute_auto_context_size_for_cache(model_path, &prof.cache_type_k, &prof.cache_type_v)
    } else {
        32768
    };
    prof
}

pub fn load_model_profile_for_ui(model_path: &str, agent_mode: bool) -> ModelTuningProfile {
    let mut profile = load_model_profile(model_path);
    if cloud::is_cloud_model(model_path) {
        return profile;
    }
    profile.auto_context_size = if profile.context_size == 0 {
        profile.effective_context_size
    } else {
        compute_auto_context_size_for_cache(
            model_path,
            &profile.cache_type_k,
            &profile.cache_type_v,
        )
    };
    if agent_mode {
        profile.effective_context_size /= profile.agent_parallelism.max(1);
    }
    profile
}

pub fn save_model_profile(model_path: &str, profile: &ModelTuningProfile) -> Result<(), String> {
    save_model_profile_to(&profiles_file_path(), model_path, profile)
}

pub fn resolve_load_config_with_profile(
    binary_path: String,
    model_path: &str,
    override_ctx: Option<u32>,
    override_mmproj: Option<String>,
) -> (ModelLoadConfig, ModelTuningProfile) {
    let profile = load_model_profile(model_path);
    resolve_load_config_from_profile(
        binary_path,
        model_path,
        profile,
        override_ctx,
        override_mmproj,
    )
}

pub(crate) fn resolve_load_config_from_profile(
    binary_path: String,
    model_path: &str,
    mut profile: ModelTuningProfile,
    override_ctx: Option<u32>,
    override_mmproj: Option<String>,
) -> (ModelLoadConfig, ModelTuningProfile) {
    profile.agent_parallelism = profile.agent_parallelism.min(2);
    let raw_ctx = match override_ctx {
        Some(c) if c > 0 => c,
        _ => profile.context_size,
    };
    let effective_ctx = if raw_ctx == 0 {
        compute_auto_context_size_for_cache(
            model_path,
            &profile.cache_type_k,
            &profile.cache_type_v,
        )
    } else {
        raw_ctx
    };
    let mmproj = match override_mmproj {
        Some(m) if !m.trim().is_empty() => Some(m),
        _ if !profile.mmproj_path.trim().is_empty() => Some(profile.mmproj_path.clone()),
        _ => None,
    };
    let flash_attn =
        profile.flash_attn || (profile.cache_type_v != "f16" && !profile.cache_type_v.is_empty());
    profile.flash_attn = flash_attn;
    profile.effective_context_size = effective_ctx;

    let load_cfg = ModelLoadConfig {
        binary_path,
        model_path: model_path.to_string(),
        mmproj_path: mmproj,
        context_size: effective_ctx,
        gpu_layers: profile.gpu_layers,
        flash_attn,
        cache_type_k: if profile.cache_type_k.trim().is_empty() {
            "f16".to_string()
        } else {
            profile.cache_type_k.clone()
        },
        cache_type_v: if profile.cache_type_v.trim().is_empty() {
            "f16".to_string()
        } else {
            profile.cache_type_v.clone()
        },
        batch_size: profile.batch_size,
        ubatch_size: profile.ubatch_size,
        threads: profile.threads,
        mlock: profile.mlock,
        no_mmap: profile.no_mmap,
        extra_args: profile.extra_args.clone(),
    };
    (load_cfg, profile)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMemoryEstimate {
    pub weight_bytes: Option<u64>,
    pub kv_bytes_per_token: Option<u64>,
    pub hybrid_attention_kv_bytes_per_token: Option<u64>,
    pub recurrent_bytes_per_sequence: Option<u64>,
    /// Reserve both supported agent slots, even for a single-sequence profile,
    /// so the recommendation remains stable when switching execution modes.
    pub recurrent_sequence_reserve: Option<u32>,
    pub recurrent_reserved_bytes: Option<u64>,
    pub context_limit: Option<u32>,
    /// Conservative KV capacity based on total host RAM, not GPU allocation.
    /// Some(0) means even the minimum aligned context does not fit this budget.
    pub host_kv_context_budget: Option<u32>,
    pub auto_context_size: u32,
}

fn host_kv_context_budget(total_ram: u64, weights: u64, per_token: u64) -> Option<u32> {
    // Keep six GiB for the OS/app and reserve another 20% of the remaining
    // headroom for runtime buffers and allocator overhead.
    let headroom = total_ram
        .saturating_sub(weights)
        .saturating_sub(6 * 1024 * 1024 * 1024);
    let budget = headroom - headroom.div_ceil(5);
    let tokens = budget.checked_div(per_token)?;
    let aligned = tokens.min(u32::MAX as u64) / 256 * 256;
    Some(if aligned < 512 { 0 } else { aligned as u32 })
}

const HYBRID_SEQUENCE_RESERVE: u32 = 2;

fn hybrid_host_kv_context_budget(
    total_ram: u64,
    weights: u64,
    attention_per_token: u64,
    recurrent_reserved: u64,
) -> Option<u32> {
    host_kv_context_budget(
        total_ram,
        weights.checked_add(recurrent_reserved)?,
        attention_per_token,
    )
}

pub fn estimate_model_memory(
    model_path: &str,
    cache_k: &str,
    cache_v: &str,
) -> ModelMemoryEstimate {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let total_ram_bytes = sys.total_memory();
    let total_ram_gb = total_ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let weight_bytes = crate::models::gguf_weight_bytes(Path::new(model_path));
    let metadata = if weight_bytes.is_some() {
        gguf_metadata::expert_shard_paths(Path::new(model_path))
            .and_then(|paths| gguf_metadata::read_metadata(paths.first()?))
    } else {
        None
    };
    let context_limit = metadata.as_ref().and_then(|m| m.context_length);
    let kv_bytes_per_token = metadata
        .as_ref()
        .and_then(|m| m.kv_bytes_per_token(cache_k, cache_v));
    let hybrid_attention_kv_bytes_per_token = metadata
        .as_ref()
        .and_then(|m| m.hybrid_attention_kv_bytes_per_token(cache_k, cache_v));
    let recurrent_bytes_per_sequence = metadata
        .as_ref()
        .and_then(|m| m.recurrent_bytes_per_sequence);
    let recurrent_reserved_bytes = recurrent_bytes_per_sequence
        .and_then(|bytes| bytes.checked_mul(u64::from(HYBRID_SEQUENCE_RESERVE)));
    let recurrent_sequence_reserve = recurrent_reserved_bytes.map(|_| HYBRID_SEQUENCE_RESERVE);
    let host_kv_context_budget = if total_ram_bytes == 0 {
        None
    } else {
        weight_bytes
            .zip(kv_bytes_per_token)
            .and_then(|(weights, per_token)| {
                host_kv_context_budget(total_ram_bytes, weights, per_token)
            })
            .or_else(|| {
                let weights = weight_bytes?;
                let per_token = hybrid_attention_kv_bytes_per_token?;
                let recurrent = recurrent_reserved_bytes?;
                hybrid_host_kv_context_budget(total_ram_bytes, weights, per_token, recurrent)
            })
    };
    let mut auto_context_size = 8192;
    if let Some(weights) = weight_bytes {
        let model_gb = weights as f64 / (1024.0 * 1024.0 * 1024.0);
        let headroom_gb = (total_ram_gb - model_gb - 6.0).max(0.0);
        auto_context_size = if headroom_gb >= 24.0 {
            65536
        } else if headroom_gb >= 12.0 {
            32768
        } else if headroom_gb >= 6.0 {
            16384
        } else {
            8192
        };
        if let Some(tokens) = host_kv_context_budget {
            // Preserve a usable runtime minimum, but expose zero separately
            // rather than claiming that the minimum fits the estimated budget.
            auto_context_size = auto_context_size.min(tokens.max(512));
        }
    }
    if let Some(limit) = context_limit {
        auto_context_size = auto_context_size.min(limit);
    }
    ModelMemoryEstimate {
        weight_bytes,
        kv_bytes_per_token,
        hybrid_attention_kv_bytes_per_token,
        recurrent_bytes_per_sequence,
        recurrent_sequence_reserve,
        recurrent_reserved_bytes,
        context_limit,
        host_kv_context_budget,
        auto_context_size,
    }
}

fn compute_auto_context_size_for_cache(model_path: &str, cache_k: &str, cache_v: &str) -> u32 {
    estimate_model_memory(model_path, cache_k, cache_v).auto_context_size
}

/// Canonical reasoning ("thinking") level for a node's `reasoningEffort` setting.
///
/// Returns `Some("off" | "low" | "medium" | "high")`, or `None` for auto / unset / unknown,
/// which leaves the model's own default untouched. Common aliases are accepted so a
/// hand-written harness (`none`, `disabled`, `false`...) is honoured instead of ignored.
pub fn normalize_reasoning_effort(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "disabled" | "disable" | "false" | "no" | "0" => Some("off"),
        "low" | "minimal" => Some("low"),
        "medium" | "med" | "normal" => Some("medium"),
        "high" | "max" | "xhigh" => Some("high"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<Value>,
    pub temperature: f32,
    pub top_p: Option<f32>,
    pub max_tokens: Option<u32>,
    pub min_p: Option<f32>,
    pub repeat_penalty: Option<f32>,
    pub seed: Option<i64>,
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub tokens_per_second: Option<f64>,
    pub prefill_ms: Option<f64>,
    pub generation_ms: Option<f64>,
    pub prompt_tokens: Option<u64>,
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
}

static INFERENCE_CALLS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static INFERENCE_PROMPT_TOKENS_TOTAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static INFERENCE_COMPLETION_TOKENS_TOTAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static INFERENCE_ESTIMATED_COST_MICROUSD: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceUsageSnapshot {
    pub calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub estimated_cost_microusd: u64,
}

impl InferenceUsageSnapshot {
    pub fn delta(self, earlier: Self) -> Self {
        Self {
            calls: self.calls.saturating_sub(earlier.calls),
            prompt_tokens: self.prompt_tokens.saturating_sub(earlier.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_sub(earlier.completion_tokens),
            estimated_cost_microusd: self
                .estimated_cost_microusd
                .saturating_sub(earlier.estimated_cost_microusd),
        }
    }

    pub fn estimated_cost_usd(self) -> f64 {
        self.estimated_cost_microusd as f64 / 1_000_000.0
    }
}

/// Estimates inference cost in micro-USD (1 USD = 1_000_000 micro-USD) using
/// conservative reference list prices per 1M input/output tokens. Local and
/// unrecognized self-hosted models report 0.
pub fn estimate_cost_microusd(model_id: &str, prompt_tokens: u64, completion_tokens: u64) -> u64 {
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower == "local"
        || lower.contains("ollama")
        || lower.contains("lmstudio")
    {
        return 0;
    }
    // Prices in milli-USD per 1,000,000 tokens ($1.00/1M = 1_000).
    let (in_milli, out_milli): (u64, u64) = if lower.contains("claude-3-5-haiku")
        || lower.contains("claude-haiku")
    {
        (800, 4_000)
    } else if lower.contains("claude-opus") || lower.contains("claude-3-opus") {
        (15_000, 75_000)
    } else if lower.contains("claude") {
        (3_000, 15_000)
    } else if lower.contains("gpt-4o-mini")
        || lower.contains("gpt-4.1-mini")
        || lower.contains("gpt-4.1-nano")
        || lower.contains("gpt-5-mini")
        || lower.contains("gpt-5-nano")
    {
        (150, 600)
    } else if lower.contains("gpt-4o") || lower.contains("gpt-4.1") || lower.contains("gpt-5") {
        (2_500, 10_000)
    } else if lower.contains("o3-mini") || lower.contains("o4-mini") || lower.contains("o1-mini") {
        (1_100, 4_400)
    } else if lower.starts_with("o1") || lower.starts_with("o3") {
        (10_000, 40_000)
    } else if lower.contains("gemini") && lower.contains("flash") {
        (150, 600)
    } else if lower.contains("gemini") {
        (1_250, 5_000)
    } else if lower.contains("deepseek") {
        (270, 1_100)
    } else if lower.contains("grok") {
        (3_000, 15_000)
    } else {
        (0, 0)
    };
    let in_cost = ((prompt_tokens as u128).saturating_mul(in_milli as u128) / 1_000)
        .min(u64::MAX as u128) as u64;
    let out_cost = ((completion_tokens as u128).saturating_mul(out_milli as u128) / 1_000)
        .min(u64::MAX as u128) as u64;
    in_cost.saturating_add(out_cost)
}

pub(crate) fn record_inference_usage(model_id: &str, prompt_tokens: u64, completion_tokens: u64) {
    use std::sync::atomic::Ordering;
    let cost = estimate_cost_microusd(model_id, prompt_tokens, completion_tokens);
    crate::runstore::record_usage(model_id, prompt_tokens, completion_tokens, cost);
    INFERENCE_CALLS_TOTAL.fetch_add(1, Ordering::Relaxed);
    INFERENCE_PROMPT_TOKENS_TOTAL.fetch_add(prompt_tokens, Ordering::Relaxed);
    INFERENCE_COMPLETION_TOKENS_TOTAL.fetch_add(completion_tokens, Ordering::Relaxed);
    if cost > 0 {
        INFERENCE_ESTIMATED_COST_MICROUSD.fetch_add(cost, Ordering::Relaxed);
    }
}

pub fn inference_usage_snapshot() -> InferenceUsageSnapshot {
    use std::sync::atomic::Ordering;
    InferenceUsageSnapshot {
        calls: INFERENCE_CALLS_TOTAL.load(Ordering::Relaxed),
        prompt_tokens: INFERENCE_PROMPT_TOKENS_TOTAL.load(Ordering::Relaxed),
        completion_tokens: INFERENCE_COMPLETION_TOKENS_TOTAL.load(Ordering::Relaxed),
        estimated_cost_microusd: INFERENCE_ESTIMATED_COST_MICROUSD.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn hybrid_context_budget_accounts_for_fixed_recurrent_state() {
        let gib = 1024 * 1024 * 1024u64;
        let without = host_kv_context_budget(16 * gib, 8 * gib, 32768).unwrap();
        let with = hybrid_host_kv_context_budget(16 * gib, 8 * gib, 32768, gib).unwrap();
        assert!(with < without);
        assert_eq!(with % 256, 0);
        assert_eq!(
            hybrid_host_kv_context_budget(16 * gib, 8 * gib, 32768, 2 * gib),
            Some(0)
        );
        assert_eq!(
            hybrid_host_kv_context_budget(u64::MAX, u64::MAX, 32768, 1),
            None
        );
        assert_eq!(HYBRID_SEQUENCE_RESERVE, 2);
    }

    #[test]
    fn host_kv_budget_reports_insufficient_capacity_without_faking_a_minimum() {
        let gib = 1024 * 1024 * 1024u64;
        assert_eq!(host_kv_context_budget(16 * gib, 12 * gib, 131072), Some(0));
        assert_eq!(host_kv_context_budget(16 * gib, 10 * gib, 131072), Some(0));
        assert_eq!(host_kv_context_budget(16 * gib, gib, 0), None);
        let capacity = host_kv_context_budget(64 * gib, 32 * gib, 131072).unwrap();
        assert_eq!(capacity % 256, 0);
        assert!(capacity > 131072);
        assert!((capacity as u64) * 131072 <= (26 * gib) * 4 / 5);
    }

    #[test]
    fn recursive_tool_schema_validates_objects_arrays_and_combinators() {
        let schema = json!({"type":"object","required":["entries"],"properties":{
            "entries":{"type":"array","minItems":1,"maxItems":2,"items":{
                "type":"object","required":["name","count"],"additionalProperties":false,
                "properties":{"name":{"type":"string","minLength":1,"maxLength":4},
                    "count":{"type":"integer","minimum":1,"maximum":10}}
            }}
        }});
        let check = |value: Value| validate_tool_schema(&schema, &value, 0, &mut 100_000);
        assert!(check(json!({"entries":[{"name":"abc","count":2}]})).is_ok());
        for invalid in [
            json!({"entries":[]}),
            json!({"entries":[{"name":"abc"}]}),
            json!({"entries":[{"name":"abc","count":0}]}),
            json!({"entries":[{"name":"abc","count":2,"extra":true}]}),
            json!({"entries":[{"name":"abcdef","count":2}]}),
        ] {
            assert!(check(invalid).is_err());
        }
        let alternatives = json!({"oneOf":[{"type":"integer"},{"type":"number"}]});
        assert!(validate_tool_schema(&alternatives, &json!(1), 0, &mut 100).is_err());
        assert!(validate_tool_schema(&alternatives, &json!(1.5), 0, &mut 100).is_ok());
        assert!(validate_tool_schema(&schema, &json!({}), 0, &mut 0).is_err());
        assert!(validate_tool_schema(&json!(true), &json!(null), 49, &mut 100).is_err());
    }

    #[test]
    fn response_tools_validate_basic_schema_constraints() {
        let offered = vec![
            json!({"type":"function","function":{"name":"read_file","parameters":{
                "type":"object","required":["path"],"additionalProperties":false,
                "properties":{"path":{"type":"string"},"mode":{"enum":["text","binary"]}}
            }}}),
        ];
        let call = |arguments: &str| ToolCall {
            id: "a".into(),
            call_type: "function".into(),
            function: ToolCallFunction {
                name: "read_file".into(),
                arguments: arguments.into(),
            },
        };
        assert!(validate_response_tools(&[call(r#"{"path":"a"}"#)], &offered).is_ok());
        for args in [
            "{}",
            r#"{"path":1}"#,
            r#"{"path":"a","unknown":true}"#,
            r#"{"path":"a","mode":"invalid"}"#,
            "[]",
            "{",
        ] {
            assert!(validate_response_tools(&[call(args)], &offered).is_err());
        }
        assert!(validate_response_tools(
            &[call(r#"{"path":"a"}"#), call(r#"{"path":"b"}"#)],
            &offered
        )
        .is_err());
    }

    #[test]
    fn discovery_architecture_cache_refreshes_after_file_replacement() {
        fn header(architecture: &str) -> Vec<u8> {
            let mut bytes = b"GGUF".to_vec();
            bytes.extend_from_slice(&3u32.to_le_bytes());
            bytes.extend_from_slice(&0u64.to_le_bytes());
            bytes.extend_from_slice(&1u64.to_le_bytes());
            let key = b"general.architecture";
            bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(&8u32.to_le_bytes());
            bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
            bytes.extend_from_slice(architecture.as_bytes());
            bytes
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        fs::write(&path, header("llama")).unwrap();
        assert_eq!(gguf_architecture(&path).as_deref(), Some("llama"));
        assert_eq!(gguf_architecture(&path).as_deref(), Some("llama"));
        fs::write(&path, header("clip")).unwrap();
        assert_eq!(gguf_architecture(&path).as_deref(), Some("clip"));
        fs::write(&path, b"invalid").unwrap();
        assert_eq!(gguf_architecture(&path), None);
        fs::write(&path, header("qwen3")).unwrap();
        assert_eq!(gguf_architecture(&path).as_deref(), Some("qwen3"));
        fs::remove_file(&path).unwrap();
        assert_eq!(gguf_architecture(&path), None);
    }

    #[test]
    fn local_api_profiles_keep_provider_and_full_model_id() {
        assert_eq!(
            model_key("cloud::ollama::org/Model"),
            "cloud::ollama::org/Model"
        );
        assert_ne!(
            model_key("cloud::ollama::org/Model"),
            model_key("cloud::lmstudio::org/Model")
        );
        assert_ne!(
            model_key("cloud::lmstudio::org/Model"),
            model_key("cloud::lmstudio::other/Model")
        );
    }

    #[test]
    fn profiles_isolate_revisions_and_share_shards_without_reusing_legacy_entries() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("repo/revision-a/model-00001-of-00002.gguf");
        let second = first.with_file_name("model-00002-of-00002.gguf");
        let other = dir.path().join("repo/revision-b/model-00001-of-00002.gguf");
        assert_eq!(
            model_key(first.to_str().unwrap()),
            model_key(second.to_str().unwrap())
        );
        assert_ne!(
            model_key(first.to_str().unwrap()),
            model_key(other.to_str().unwrap())
        );
        let profiles = dir.path().join("profiles.json");
        fs::write(
            &profiles,
            r#"{"model-00001-of-00002.gguf":{"contextSize":65536}}"#,
        )
        .unwrap();
        assert_eq!(
            load_model_profile_from(&profiles, first.to_str().unwrap()).context_size,
            0
        );
        let profile = ModelTuningProfile {
            context_size: 16384,
            ..Default::default()
        };
        save_model_profile_to(&profiles, first.to_str().unwrap(), &profile).unwrap();
        assert_eq!(
            load_model_profile_from(&profiles, second.to_str().unwrap()).context_size,
            16384
        );
        assert_eq!(
            load_model_profile_from(&profiles, other.to_str().unwrap()).context_size,
            0
        );
        assert!(fs::read_to_string(&profiles)
            .unwrap()
            .contains("\"model-00001-of-00002.gguf\""));
    }

    #[test]
    fn profile_writes_respect_lock_and_preserve_existing_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        let profile = ModelTuningProfile {
            context_size: 4096,
            ..Default::default()
        };
        save_model_profile_to(&path, "first.gguf", &profile).unwrap();
        let original = fs::read(&path).unwrap();
        let lock = lock_model_profiles(&path).unwrap();
        assert!(save_model_profile_to(&path, "second.gguf", &profile).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        drop(lock);
        save_model_profile_to(&path, "second.gguf", &profile).unwrap();
        assert_eq!(
            load_model_profile_from(&path, "first.gguf").context_size,
            4096
        );
        assert_eq!(
            load_model_profile_from(&path, "second.gguf").context_size,
            4096
        );
    }

    #[test]
    fn invalid_profiles_are_not_silently_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        fs::write(&path, b"invalid json").unwrap();
        assert!(
            save_model_profile_to(&path, "model.gguf", &ModelTuningProfile::default()).is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"invalid json");
    }

    #[test]
    fn legacy_model_profiles_default_to_automatic_agent_context() {
        let profile: ModelTuningProfile = serde_json::from_str(r#"{"contextSize":32768}"#).unwrap();
        assert_eq!(profile.agent_parallelism, 0);
    }

    #[test]
    fn saves_and_loads_model_tuning_profile_forcing_flash_attn_for_kv_quant() {
        let tmp = std::env::temp_dir().join(format!(
            "loors-prof-test-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let prof = ModelTuningProfile {
            context_size: 131072,
            agent_parallelism: 1,
            cache_type_k: "q8_0".to_string(),
            cache_type_v: "q4_0".to_string(),
            flash_attn: false,
            batch_size: 4096,
            ..Default::default()
        };

        save_model_profile_to(&tmp, "C:\\models\\Inkling-2-Mini-UD-Q4_K_XL.gguf", &prof).unwrap();
        let loaded = load_model_profile_from(&tmp, "C:\\models\\Inkling-2-Mini-UD-Q4_K_XL.gguf");
        assert_eq!(
            load_model_profile_from(&tmp, "D:\\other\\Inkling-2-Mini-UD-Q4_K_XL.gguf").context_size,
            0
        );
        assert_eq!(loaded.context_size, 131072);
        assert_eq!(loaded.agent_parallelism, 1);
        assert_eq!(loaded.cache_type_k, "q8_0");
        assert_eq!(loaded.cache_type_v, "q4_0");
        assert!(loaded.flash_attn);
        assert_eq!(loaded.batch_size, 4096);

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn inference_cost_estimator_and_usage_snapshot_track_deltas() {
        assert_eq!(estimate_cost_microusd("local", 10_000, 5_000), 0);
        assert_eq!(
            estimate_cost_microusd("gpt-4o-mini", 1_000_000, 1_000_000),
            750_000
        );
        assert_eq!(
            estimate_cost_microusd("claude-3-7-sonnet", 1_000_000, 0),
            3_000_000
        );
        assert_eq!(
            estimate_cost_microusd("unknown-selfhosted-model", 100_000, 100_000),
            0
        );

        let before = inference_usage_snapshot();
        record_inference_usage("gpt-4o-mini", 10_000, 2_000);
        let after = inference_usage_snapshot();
        let diff = after.delta(before);
        assert!(diff.calls >= 1);
        assert!(diff.prompt_tokens >= 10_000);
        assert!(diff.completion_tokens >= 2_000);
        assert!(diff.estimated_cost_microusd >= 2_700);
    }
}
