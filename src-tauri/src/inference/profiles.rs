//! The load settings remembered for each model.

use crate::inference::Reasoning;

use super::types::{ChatMessage, ModelLoadConfig, ModelTuningProfile, ToolCall};
use super::{cloud, gguf_metadata, llama_cpp};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn profiles_file_path() -> PathBuf {
    crate::paths::loors_data_dir().join("model_profiles.json")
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
pub(super) fn lock_model_profiles(path: &Path) -> Result<fs::File, String> {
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
        .map_err(|e| format!("Could not serialize the model profiles: {e}"))?;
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
        .map_err(|e| format!("Could not save model_profiles.json: {e}"))?;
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

/// The `mmprojPath` that turns the vision projector off. Empty means automatic.
pub const MMPROJ_NONE: &str = "none";

/// The projector a profile loads: the one it names, none when it says so, and otherwise the
/// projector downloaded with the model (in its folder, or the folder above for quantization
/// subfolders), so a vision model sees images without a setting nobody knows about.
pub fn selected_projector(configured: &str, model_path: &str) -> Option<String> {
    match configured.trim() {
        MMPROJ_NONE => None,
        "" => projector_beside(Path::new(model_path)),
        path => Some(path.to_owned()),
    }
}

fn projector_beside(model: &Path) -> Option<String> {
    // Judge by the file name alone: folders are not part of it, and Windows separates them
    // with `\`, which the name check does not split on.
    let file_name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    };
    if crate::models::is_gguf_projector(&file_name(model)) {
        return None;
    }
    let folder = model.parent()?;
    [Some(folder), folder.parent()]
        .into_iter()
        .flatten()
        .find_map(|dir| {
            let mut found: Vec<PathBuf> = fs::read_dir(dir)
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_file() && crate::models::is_gguf_projector(&file_name(path)))
                .collect();
            found.sort_by_key(|path| {
                crate::models::projector_rank(&file_name(path), &file_name(model))
            });
            found
                .first()
                .map(|path| path.to_string_lossy().into_owned())
        })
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
        Some(m) if m.trim() == MMPROJ_NONE => None,
        Some(m) if !m.trim().is_empty() => Some(m),
        _ => selected_projector(&profile.mmproj_path, model_path),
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
        disable_mtp: profile.disable_mtp,
        gpu_margin_mb: profile.gpu_margin_mb,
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
    /// Upper bound for an architecture without an exact layout (display only, never used to plan a load).
    pub approx_kv_bytes_per_token: Option<u64>,
    pub approx_recurrent_reserved_bytes: Option<u64>,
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

pub(super) fn host_kv_context_budget(total_ram: u64, weights: u64, per_token: u64) -> Option<u32> {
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

pub(super) const HYBRID_SEQUENCE_RESERVE: u32 = 2;

pub(super) fn hybrid_host_kv_context_budget(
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
    let approx_kv_bytes_per_token =
        if kv_bytes_per_token.is_none() && hybrid_attention_kv_bytes_per_token.is_none() {
            metadata
                .as_ref()
                .and_then(|m| m.approx_kv_bytes_per_token(cache_k, cache_v))
        } else {
            None
        };
    let approx_recurrent_reserved_bytes = approx_kv_bytes_per_token.and_then(|_| {
        metadata
            .as_ref()?
            .approx_recurrent_bytes_per_sequence?
            .checked_mul(u64::from(HYBRID_SEQUENCE_RESERVE))
    });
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
        approx_kv_bytes_per_token,
        approx_recurrent_reserved_bytes,
        recurrent_bytes_per_sequence,
        recurrent_sequence_reserve,
        recurrent_reserved_bytes,
        context_limit,
        host_kv_context_budget,
        auto_context_size,
    }
}

pub(super) fn compute_auto_context_size_for_cache(
    model_path: &str,
    cache_k: &str,
    cache_v: &str,
) -> u32 {
    estimate_model_memory(model_path, cache_k, cache_v).auto_context_size
}

/// Canonical reasoning ("thinking") level for a node's `reasoningEffort` setting.
///
/// Returns `Some("off" | "low" | "medium" | "high")`, or `None` for auto / unset / unknown,
/// which leaves the model's own default untouched. Common aliases are accepted so a
/// hand-written workflow (`none`, `disabled`, `false`...) is honoured instead of ignored.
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

/// How far a local server is through evaluating the prompt (prefill), before the first token.
/// `cache` tokens were reused from the KV cache, so only `total - cache` are actually computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptProgress {
    pub processed: u64,
    pub total: u64,
    pub cache: u64,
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
    pub reasoning: Option<Reasoning>,
}

pub(super) static INFERENCE_CALLS_TOTAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(super) static INFERENCE_PROMPT_TOKENS_TOTAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(super) static INFERENCE_COMPLETION_TOKENS_TOTAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(super) static INFERENCE_ESTIMATED_COST_MICROUSD: std::sync::atomic::AtomicU64 =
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
        || lower.starts_with("chatgpt-plan/")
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
mod projector_tests {
    use super::*;

    #[test]
    fn a_projector_downloaded_with_the_model_is_used_unless_turned_off() {
        let root = std::env::temp_dir().join(format!("loors-mmproj-{}", std::process::id()));
        let quant = root.join("UD-Q4_K_M");
        fs::create_dir_all(&quant).unwrap();
        let model = quant.join("Model-Q4_K_M-00001-of-00002.gguf");
        fs::write(&model, b"").unwrap();
        let model = model.to_string_lossy().into_owned();
        assert_eq!(selected_projector("", &model), None);
        fs::write(root.join("mmproj-BF16.gguf"), b"").unwrap();
        fs::write(root.join("mmproj-F16.gguf"), b"").unwrap();
        let found = selected_projector("", &model).unwrap();
        assert!(found.ends_with("mmproj-F16.gguf"), "{found}");
        assert_eq!(selected_projector("none", &model), None);
        assert_eq!(
            selected_projector("/x/p.gguf", &model).as_deref(),
            Some("/x/p.gguf")
        );
        let _ = fs::remove_dir_all(&root);
    }
}
