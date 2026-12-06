use crate::inference::{ChatRequest, ChatResponse, ModelLoadConfig, ToolCall, ToolCallFunction};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::{
    Mutex, OwnedSemaphorePermit, RwLock, RwLockReadGuard, RwLockWriteGuard, Semaphore,
};

#[derive(Debug, Clone, Serialize)]
pub struct ModelLoadProgressEvent {
    pub stage: String,
    pub model_name: String,
    pub percent: Option<u8>,
    pub message: String,
}

type LoadListener = Arc<dyn Fn(ModelLoadProgressEvent) + Send + Sync>;
static MODEL_LOAD_LISTENER: OnceLock<std::sync::Mutex<Option<LoadListener>>> = OnceLock::new();

pub fn set_model_load_listener<F>(f: F)
where
    F: Fn(ModelLoadProgressEvent) + Send + Sync + 'static,
{
    let cell = MODEL_LOAD_LISTENER.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(Arc::new(f));
    }
}

fn emit_load_progress(
    stage: &str,
    model_name: &str,
    percent: Option<u8>,
    message: impl Into<String>,
) {
    if let Some(cell) = MODEL_LOAD_LISTENER.get() {
        if let Ok(guard) = cell.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ModelLoadProgressEvent {
                    stage: stage.to_string(),
                    model_name: model_name.to_string(),
                    percent,
                    message: message.into(),
                });
            }
        }
    }
}

// Serialize progress emission with closing the gate so stderr from a previous
// child cannot overwrite a terminal event or a subsequent load.
struct LoadProgressGate(Arc<std::sync::Mutex<bool>>);

impl LoadProgressGate {
    fn new() -> Self {
        Self(Arc::new(std::sync::Mutex::new(true)))
    }
    fn close(&self) {
        if let Ok(mut open) = self.0.lock() {
            *open = false;
        }
    }
}

impl Drop for LoadProgressGate {
    fn drop(&mut self) {
        self.close();
    }
}

fn emit_stderr_progress(
    gate: &std::sync::Mutex<bool>,
    model: &str,
    percent: u8,
    message: impl Into<String>,
) {
    if let Ok(open) = gate.lock() {
        if *open {
            emit_load_progress("loading", model, Some(percent), message);
        }
    }
}

const MAX_STDERR_LINE: usize = 4096;
const MAX_STDERR_TAIL: usize = 20;

#[derive(Default)]
struct BoundedStderrLine {
    bytes: Vec<u8>,
    truncated: bool,
}

impl BoundedStderrLine {
    fn push(&mut self, byte: u8) -> Option<String> {
        if byte == b'\n' {
            return self.finish();
        }
        if self.bytes.len() < MAX_STDERR_LINE {
            self.bytes.push(byte);
        } else {
            self.truncated = true;
        }
        None
    }
    fn finish(&mut self) -> Option<String> {
        let mut line = String::from_utf8_lossy(&self.bytes).trim().to_owned();
        self.bytes.clear();
        if std::mem::take(&mut self.truncated) {
            line.push_str(" [truncated]");
        }
        if line.is_empty() {
            None
        } else {
            Some(line)
        }
    }
}

#[derive(Default)]
struct StartupDiagnostics {
    tail: Vec<String>,
    gpu_memory_failure: bool,
    explicit_gpu_oom: bool,
    host_memory_failure: bool,
    allocation_failure: bool,
}

impl StartupDiagnostics {
    fn record(&mut self, line: String) {
        let lower = line.to_ascii_lowercase();
        let oom = [
            "out of memory",
            "out_of_memory",
            "outofmemory",
            "cuda_error_out_of_memory",
            "hiperroroutofmemory",
            "vk_error_out_of_device_memory",
            "vk_error_out_of_host_memory",
            "bad_alloc",
            "cannot allocate memory",
            "not enough memory",
        ]
        .iter()
        .any(|marker| lower.contains(marker));
        let failed_allocation = ["failed to allocate", "allocation failed", "failed to alloc"]
            .iter()
            .any(|marker| lower.contains(marker));
        if oom || failed_allocation {
            let explicit_host = lower.contains("out_of_host_memory")
                || lower.contains("bad_alloc")
                || lower.contains("cpu buffer")
                || lower.contains("host buffer");
            let explicit_gpu = !explicit_host
                && [
                    "cuda",
                    "vulkan",
                    "metal",
                    "hip",
                    "rocm",
                    "gpu",
                    "device memory",
                    "device_memory",
                ]
                .iter()
                .any(|marker| lower.contains(marker));
            self.gpu_memory_failure |= explicit_gpu;
            self.explicit_gpu_oom |= oom && explicit_gpu;
            self.host_memory_failure |= explicit_host;
            self.allocation_failure |= !explicit_gpu && !explicit_host;
        }
        if self.tail.len() >= MAX_STDERR_TAIL {
            self.tail.remove(0);
        }
        self.tail.push(line);
    }

    fn retryable_gpu_oom(&self) -> bool {
        self.explicit_gpu_oom && !self.host_memory_failure
    }

    fn hint(&self) -> &'static str {
        if self.gpu_memory_failure && self.host_memory_failure {
            "Possible GPU and host memory exhaustion. Close memory-intensive applications, reduce context/batch size or select a smaller GGUF."
        } else if self.gpu_memory_failure {
            "Possible GPU memory exhaustion. Try fewer GPU layers, automatic GPU fitting, a smaller context or a more compact GGUF."
        } else if self.host_memory_failure {
            "Possible host RAM exhaustion. Close memory-intensive applications, reduce context/batch size or select a smaller GGUF. Moving more layers to CPU may worsen RAM pressure."
        } else if self.allocation_failure {
            "A memory allocation failed. Reduce context/batch size, check RAM and GPU memory, or select a smaller GGUF."
        } else {
            ""
        }
    }

    fn report(&self) -> String {
        let tail = self.tail.join("\n");
        let tail = regex::Regex::new(r"\x1b\[[0-9;]*[a-zA-Z]")
            .map(|re| re.replace_all(&tail, "").into_owned())
            .unwrap_or(tail);
        if self.hint().is_empty() {
            tail
        } else {
            format!("{}\n{tail}", self.hint())
        }
    }
}

async fn finish_startup_diagnostics(reader: &mut Option<tokio::task::JoinHandle<()>>) {
    if let Some(mut task) = reader.take() {
        // After exit, wait briefly for the final stderr lines. A descendant
        // holding the pipe open must not prevent error reporting indefinitely.
        if tokio::time::timeout(Duration::from_millis(500), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
}

/// Extra arguments are tuning-only. Never permit overriding the model path,
/// networking, file access, context budget, parallelism or managed runtime flags.
pub(crate) fn validated_extra_args(raw: &str) -> Result<Vec<String>, String> {
    if raw.len() > 4096 {
        return Err("Additional llama.cpp flags exceed 4096 bytes".into());
    }
    let mut tokens = raw.split_whitespace();
    let mut args = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(token) = tokens.next() {
        let (flag, inline_value) = match token.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (token, None),
        };
        if !matches!(
            flag,
            "--rope-scaling"
                | "--rope-scale"
                | "--rope-freq-base"
                | "--rope-freq-scale"
                | "--yarn-orig-ctx"
                | "--yarn-ext-factor"
                | "--yarn-attn-factor"
                | "--yarn-beta-fast"
                | "--yarn-beta-slow"
                | "--reasoning-budget"
        ) {
            return Err(format!("Unsupported additional llama.cpp flag: {flag}. Use the managed settings for model, context and runtime options."));
        }
        if !seen.insert(flag) {
            return Err(format!("Duplicate additional llama.cpp flag: {flag}"));
        }
        let value = inline_value
            .or_else(|| tokens.next())
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        let valid = match flag {
            "--rope-scaling" => matches!(value, "none" | "linear" | "yarn"),
            "--yarn-orig-ctx" => value.parse::<u32>().is_ok_and(|v| v > 0),
            "--reasoning-budget" => value.parse::<i32>().is_ok_and(|v| v >= -1),
            "--yarn-ext-factor" => value
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && v >= -1.0),
            _ => value.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.0),
        };
        if !valid {
            return Err(format!("Invalid value for {flag}"));
        }
        args.push(flag.to_owned());
        args.push(value.to_owned());
    }
    Ok(args)
}

pub(crate) fn validate_model_files(
    model_path: &str,
    projector: Option<&str>,
) -> Result<String, String> {
    let path = Path::new(model_path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid model filename")?;
    if !name.to_ascii_lowercase().ends_with(".gguf") {
        return Err("Select a GGUF language model".into());
    }
    let first = if let Some((prefix, _, count)) = crate::models::split_gguf_name(name) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .ok_or("Invalid GGUF extension")?;
        path.with_file_name(format!("{prefix}-00001-of-{count:05}.{ext}"))
    } else {
        path.to_path_buf()
    };
    if crate::models::gguf_weight_bytes(&first).is_none() {
        return Err(format!(
            "Missing, empty or incomplete GGUF model: {}",
            first.display()
        ));
    }
    let model_metadata = super::gguf_metadata::read_metadata(&first);
    if model_metadata
        .as_ref()
        .is_some_and(|m| m.architecture == "clip")
        || (model_metadata.is_none() && name.to_ascii_lowercase().contains("mmproj"))
    {
        return Err("Select a GGUF language model, not a multimodal projector".into());
    }
    if let Some(projector) = projector {
        let p = Path::new(projector);
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".gguf")
            || crate::models::split_gguf_name(name).is_some()
            || crate::models::gguf_weight_bytes(p).is_none()
        {
            return Err(format!(
                "Missing or invalid multimodal projector: {projector}"
            ));
        }
        // llama.cpp's mtmd projectors use the GGUF clip architecture.
        // This identifies the file role, not compatibility with the text model.
        let metadata = super::gguf_metadata::read_metadata(p)
            .ok_or_else(|| format!("Cannot read GGUF projector metadata: {projector}"))?;
        if metadata.architecture != "clip" {
            return Err(format!(
                "Expected a multimodal projector (clip architecture), found {}: {projector}",
                metadata.architecture
            ));
        }
    }
    first
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Invalid GGUF path encoding".into())
}

fn short_model_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMemorySample {
    pub model_path: String,
    pub pid: u32,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub macos_physical_footprint_bytes: Option<u64>,
    pub amd_gpu_memory: Option<crate::hardware::AmdProcessMemory>,
    pub nvidia_gpu_memory: Vec<crate::hardware::NvidiaProcessMemory>,
    pub windows_gpu_memory: Vec<crate::hardware::WindowsGpuProcessMemory>,
    pub context_size: u32,
    pub effective_ubatch_size: u32,
    pub memory_retry_used: bool,
    pub mtp_enabled: bool,
    pub moe_offload_mode: &'static str,
    pub moe_requested_cpu_layers: Option<u64>,
    pub moe_requested_expert_weight_bytes: Option<u64>,
    pub last_speculative: Option<SpeculativeSample>,
    pub speculative_totals: SpeculativeTotals,
    pub mtp_observations: MtpObservations,
    pub generation_totals: GenerationTotals,
    pub prefill_totals: GenerationTotals,
    pub peaks: RuntimeMemoryPeaks,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMemoryPeaks {
    pub sample_count: u64,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub macos_physical_footprint_bytes: Option<u64>,
    pub amd_vram_bytes: Option<u64>,
    pub amd_gtt_bytes: Option<u64>,
    pub nvidia_bytes_by_uuid: BTreeMap<String, u64>,
    pub windows_gpu_by_adapter: BTreeMap<String, crate::hardware::WindowsGpuProcessMemory>,
}

impl RuntimeMemoryPeaks {
    fn observe(
        &mut self,
        resident: u64,
        virtual_bytes: u64,
        macos_footprint: Option<u64>,
        amd: Option<&crate::hardware::AmdProcessMemory>,
        nvidia: &[crate::hardware::NvidiaProcessMemory],
        windows: &[crate::hardware::WindowsGpuProcessMemory],
    ) {
        self.sample_count = self.sample_count.saturating_add(1);
        self.resident_bytes = self.resident_bytes.max(resident);
        self.virtual_bytes = self.virtual_bytes.max(virtual_bytes);
        self.macos_physical_footprint_bytes =
            self.macos_physical_footprint_bytes.max(macos_footprint);
        if let Some(amd) = amd {
            self.amd_vram_bytes = self.amd_vram_bytes.max(amd.vram_bytes);
            self.amd_gtt_bytes = self.amd_gtt_bytes.max(amd.gtt_bytes);
        }
        for gpu in windows {
            if let Some(peak) = self.windows_gpu_by_adapter.get_mut(&gpu.adapter_id) {
                peak.dedicated_bytes = peak.dedicated_bytes.max(gpu.dedicated_bytes);
                peak.shared_bytes = peak.shared_bytes.max(gpu.shared_bytes);
            } else if self.windows_gpu_by_adapter.len() < 64 {
                self.windows_gpu_by_adapter
                    .insert(gpu.adapter_id.clone(), gpu.clone());
            }
        }
        for gpu in nvidia {
            let Some(bytes) = gpu.used_bytes else {
                continue;
            };
            if let Some(peak) = self.nvidia_bytes_by_uuid.get_mut(&gpu.gpu_uuid) {
                *peak = (*peak).max(bytes);
            } else if self.nvidia_bytes_by_uuid.len() < 64 {
                self.nvidia_bytes_by_uuid
                    .insert(gpu.gpu_uuid.clone(), bytes);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeculativeSample {
    pub drafted: u64,
    pub accepted: u64,
}

fn speculative_sample(t: &Value) -> Option<SpeculativeSample> {
    let drafted = t.get("draft_n")?.as_u64()?;
    let accepted = t.get("draft_n_accepted")?.as_u64()?;
    (accepted <= drafted).then_some(SpeculativeSample { drafted, accepted })
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeculativeTotals {
    pub measured_generations: u64,
    pub drafted: u64,
    pub accepted: u64,
}

impl SpeculativeTotals {
    fn observe(&mut self, sample: &SpeculativeSample) {
        let Some(drafted) = self.drafted.checked_add(sample.drafted) else {
            return;
        };
        let Some(accepted) = self.accepted.checked_add(sample.accepted) else {
            return;
        };
        let Some(measured_generations) = self.measured_generations.checked_add(1) else {
            return;
        };
        self.drafted = drafted;
        self.accepted = accepted;
        self.measured_generations = measured_generations;
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationTotals {
    pub measured_generations: u64,
    pub tokens: u64,
    pub milliseconds: f64,
}

impl GenerationTotals {
    fn observe(&mut self, tokens: u64, milliseconds: f64) {
        if tokens == 0 || !milliseconds.is_finite() || milliseconds <= 0.0 {
            return;
        }
        let Some(total_tokens) = self.tokens.checked_add(tokens) else {
            return;
        };
        let Some(count) = self.measured_generations.checked_add(1) else {
            return;
        };
        let total_ms = self.milliseconds + milliseconds;
        if !total_ms.is_finite() {
            return;
        }
        self.tokens = total_tokens;
        self.milliseconds = total_ms;
        self.measured_generations = count;
    }
}

/// Paired, completed MTP observations from the same runtime timing event.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MtpObservations {
    pub generation: GenerationTotals,
    pub speculation: SpeculativeTotals,
}

impl MtpObservations {
    fn observe(&mut self, tokens: u64, milliseconds: f64, sample: &SpeculativeSample) {
        if sample.drafted == 0 || sample.accepted > sample.drafted || sample.accepted > tokens {
            return;
        }
        let mut generation = self.generation.clone();
        let mut speculation = self.speculation.clone();
        generation.observe(tokens, milliseconds);
        speculation.observe(sample);
        if generation.measured_generations == self.generation.measured_generations
            || speculation.measured_generations == self.speculation.measured_generations
        {
            return;
        }
        self.generation = generation;
        self.speculation = speculation;
    }
}

fn mtp_timing_sample(t: &Value) -> Option<(u64, f64, SpeculativeSample)> {
    let tokens = t.get("predicted_n")?.as_u64()?;
    let ms = valid_timing(t.get("predicted_ms"))?;
    let speculative = speculative_sample(t)?;
    if tokens == 0 || ms <= 0.0 || speculative.drafted == 0 || speculative.accepted > tokens {
        return None;
    }
    Some((tokens, ms, speculative))
}

#[derive(Default)]
struct RuntimeMemoryHistory {
    generation_totals: GenerationTotals,
    prefill_totals: GenerationTotals,
    speculative_totals: SpeculativeTotals,
    mtp_observations: MtpObservations,
    last_speculative: Option<SpeculativeSample>,
    peaks: RuntimeMemoryPeaks,
    latest: Option<(tokio::time::Instant, RuntimeMemorySample)>,
}

const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
const MEMORY_SAMPLE_MAX_AGE: Duration = Duration::from_secs(20);

fn sample_process_memory(pid: u32) -> Option<(u64, u64)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    if system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    ) == 0
    {
        return None;
    }
    let process = system.process(pid)?;
    let resident = process.memory();
    let virtual_bytes = process.virtual_memory();
    if resident == 0 && virtual_bytes == 0 {
        return None;
    }
    Some((resident, virtual_bytes))
}

struct ActiveRuntime {
    identity: Arc<()>,
    model_id: String,
    api_key: Option<String>,
    config: ModelLoadConfig,
    // Preserve the requested configuration for lease matching after a
    // transient memory retry. The actual config is still used for rollback.
    retry_original: Option<ModelLoadConfig>,
    moe_offload: MoeOffload,
    moe_requested_cpu_layers: Option<u64>,
    moe_requested_expert_weight_bytes: Option<u64>,
    mtp_enabled: bool,
    slots: Option<u32>,
    shared_context: Option<Arc<Semaphore>>,
    port: u16,
    child: Child,
    // Keep shared file locks for the lifetime of the child runtime.
    _model_file_locks: Vec<std::fs::File>,
    prompt_counts: PromptCountCache,
    memory_history: RuntimeMemoryHistory,
}

pub struct RuntimeLease<'a> {
    pub port: u16,
    _guard: RwLockReadGuard<'a, ()>,
}

#[derive(Clone, Default)]
pub struct LlamaCppManager {
    admission: Arc<Mutex<()>>,
    leases: Arc<RwLock<()>>,
    active: Arc<Mutex<Option<ActiveRuntime>>>,
}

// The embedded runtime is a loopback-only service. Never send local prompts
// or tool payloads through an environment proxy or follow HTTP redirects.
fn build_local_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(300))
        .build()
}

fn local_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            build_local_client().map_err(|e| format!("Cannot initialize local HTTP client: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn runtime_random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot obtain randomness for local runtime")?;
    Ok(bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(""))
}

fn authenticate_local(
    request: reqwest::RequestBuilder,
    key: Option<&str>,
) -> reqwest::RequestBuilder {
    match key {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

fn local_api_key_file() -> Result<(String, tempfile::NamedTempFile), String> {
    use std::io::Write;
    let key = runtime_random_token()?;
    let mut file = tempfile::NamedTempFile::new()
        .map_err(|_| "Cannot create local runtime credential file")?;
    file.write_all(key.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| "Cannot initialize local runtime credential file")?;
    Ok((key, file))
}

const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_GENERATED_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOOL_CALLS: usize = 64;
const GENERATION_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

// Transport keepalives and repeated metadata do not count as model progress.
struct GenerationWatchdog {
    deadline: tokio::time::Instant,
}

impl GenerationWatchdog {
    fn new(now: tokio::time::Instant) -> Self {
        Self {
            deadline: now + GENERATION_IDLE_TIMEOUT,
        }
    }

    fn progress(&mut self, now: tokio::time::Instant) {
        self.deadline = now + GENERATION_IDLE_TIMEOUT;
    }

    fn check(&self, now: tokio::time::Instant) -> Result<(), String> {
        if now >= self.deadline {
            Err("llama-server produced no generation progress for 300 seconds. The request was interrupted; try a shorter context or check the runtime.".into())
        } else {
            Ok(())
        }
    }

    async fn next<T>(
        &self,
        future: impl std::future::Future<Output = T>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<T, String> {
        check_load_cancel(cancel)?;
        self.check(tokio::time::Instant::now())?;
        let result = wait_or_cancel(tokio::time::timeout_at(self.deadline, future), cancel).await?;
        match result {
            Ok(value) => Ok(value),
            Err(_) => Err("llama-server produced no generation progress for 300 seconds. The request was interrupted; try a shorter context or check the runtime.".into()),
        }
    }
}

fn append_sse_piece(buffer: &mut Vec<u8>, piece: &[u8]) -> Result<(), String> {
    if piece.len() > MAX_SSE_LINE_BYTES.saturating_sub(buffer.len()) {
        return Err("llama-server SSE line exceeds 2 MiB".into());
    }
    buffer.extend_from_slice(piece);
    Ok(())
}

// Accumulate transport fragments and decode only a complete UTF-8 line.
fn take_sse_piece(buffer: &mut Vec<u8>, piece: &[u8]) -> Result<Option<String>, String> {
    append_sse_piece(buffer, piece)?;
    if !piece.ends_with(b"\n") {
        return Ok(None);
    }
    let raw = std::mem::take(buffer);
    String::from_utf8(raw)
        .map(Some)
        .map_err(|_| "Invalid UTF-8 in llama-server SSE stream".into())
}

fn count_generated_bytes(total: &mut usize, bytes: usize) -> Result<(), String> {
    if bytes > MAX_GENERATED_BYTES.saturating_sub(*total) {
        return Err("llama-server generated output exceeds 32 MiB".into());
    }
    *total += bytes;
    Ok(())
}

#[derive(Default)]
struct ToolCallParts {
    id: Option<String>,
    name: String,
    arguments: String,
}

const UNADVERTISED_TOOL_ERROR: &str = "llama-server requested a function not offered for this turn";

pub(crate) fn unadvertised_tool_error(name: &str) -> String {
    // Only expose bounded identifier characters; arbitrary model text must not
    // become a recovery instruction or an error containing control characters.
    if !name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        format!("{UNADVERTISED_TOOL_ERROR}: {name}")
    } else {
        UNADVERTISED_TOOL_ERROR.into()
    }
}

pub(crate) fn rejected_tool_name(error: &str) -> Option<Option<&str>> {
    if error == UNADVERTISED_TOOL_ERROR {
        return Some(None);
    }
    error
        .strip_prefix(UNADVERTISED_TOOL_ERROR)
        .and_then(|suffix| suffix.strip_prefix(": "))
        .map(Some)
}

fn finalize_tool_calls(
    parts: BTreeMap<usize, ToolCallParts>,
    finish_reason: Option<&str>,
    offered_tools: Option<&Value>,
) -> Result<Vec<ToolCall>, String> {
    if parts.is_empty() {
        if finish_reason == Some("tool_calls") {
            return Err("llama-server reported tool_calls without any complete calls".into());
        }
        return Ok(Vec::new());
    }
    if finish_reason == Some("length") {
        // Output hit the token limit mid tool call (typically a large
        // write_file): the arguments are cut off and unusable. Drop them and
        // let the caller treat the turn as truncated and retry.
        return Ok(Vec::new());
    }
    if finish_reason != Some("tool_calls") {
        return Err(format!(
            "llama-server returned tool calls with unexpected finish reason: {}",
            finish_reason.unwrap_or("none")
        ));
    }
    let mut ids = std::collections::HashSet::new();
    let mut calls = Vec::with_capacity(parts.len());
    for (expected, (index, part)) in parts.into_iter().enumerate() {
        if expected != index || part.name.is_empty() {
            return Err("Incomplete llama-server tool call sequence".into());
        }
        if !offered_tools
            .and_then(Value::as_array)
            .is_some_and(|tools| {
                tools.iter().any(|tool| {
                    tool.get("type").and_then(Value::as_str) == Some("function")
                        && tool.pointer("/function/name").and_then(Value::as_str)
                            == Some(part.name.as_str())
                })
            })
        {
            return Err(unadvertised_tool_error(&part.name));
        }
        let arguments: Value = serde_json::from_str(&part.arguments)
            .map_err(|_| "Invalid JSON in llama-server tool arguments")?;
        if !arguments.is_object() {
            return Err("llama-server tool arguments must be a JSON object".into());
        }
        let id = part.id.unwrap_or_else(|| format!("call_{index}"));
        if !ids.insert(id.clone()) {
            return Err("Duplicate llama-server tool call ID".into());
        }
        calls.push(ToolCall {
            id,
            call_type: "function".into(),
            function: ToolCallFunction {
                name: part.name,
                arguments: part.arguments,
            },
        });
    }
    Ok(calls)
}

async fn bounded_http_error(mut response: reqwest::Response) -> String {
    const LIMIT: usize = 8192;
    let mut bytes = Vec::new();
    while bytes.len() < LIMIT {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let count = (LIMIT - bytes.len()).min(chunk.len());
                bytes.extend_from_slice(&chunk[..count]);
            }
            _ => break,
        }
    }
    let mut message = String::from_utf8_lossy(&bytes).into_owned();
    if bytes.len() == LIMIT {
        message.push_str(" [truncated]");
    }
    message
}

// An idle listener must fail three consecutive probes before being retired.
// Busy periods reset the streak and defer probing, so slow inference is not
// mistaken for an unhealthy idle server.
struct IdleRuntimeWatchdog {
    failures: u8,
    next_probe: tokio::time::Instant,
}

impl IdleRuntimeWatchdog {
    const INTERVAL: Duration = Duration::from_secs(15);

    fn new() -> Self {
        Self {
            failures: 0,
            next_probe: tokio::time::Instant::now() + Self::INTERVAL,
        }
    }
    fn busy(&mut self) {
        self.failures = 0;
        self.next_probe = tokio::time::Instant::now() + Self::INTERVAL;
    }
    fn probe_due(&self) -> bool {
        tokio::time::Instant::now() >= self.next_probe
    }
    fn record_probe(&mut self, responsive: bool) -> bool {
        self.next_probe = tokio::time::Instant::now() + Self::INTERVAL;
        self.failures = if responsive {
            0
        } else {
            self.failures.saturating_add(1)
        };
        self.failures >= 3
    }
}

impl LlamaCppManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Force a fresh runtime under the same admission and lease locks as
    /// normal loading; preflight happens before the old runtime is stopped.
    pub async fn reload(&self, config: ModelLoadConfig) -> Result<u16, String> {
        let _admission = self.admission.lock().await;
        let _exclusive = self.leases.write().await;
        self.replace_runtime(config, None, None).await
    }

    // The caller must hold admission and the exclusive lease. Both explicit
    // reloads and agent-driven switches use this transaction. Never return the
    // restored server as if it were the requested model.
    async fn replace_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<u16, String> {
        check_load_cancel(cancel)?;
        let previous = self.active.lock().await.as_mut().and_then(|current| {
            matches!(current.child.try_wait(), Ok(None)).then(|| {
                (
                    current.config.clone(),
                    current.slots,
                    current.retry_original.clone(),
                    current.moe_offload,
                    current.mtp_enabled,
                )
            })
        });
        let result = self
            .replace_runtime_inner(config, slots, cancel, previous.is_none())
            .await;
        let Err(error) = result else {
            return result;
        };
        if self.active_model().await.is_some() {
            return Err(error);
        }
        let Some((config, slots, original, moe, mtp)) = previous else {
            return Err(error);
        };

        // Restore only once. An independent, bounded cancellation flag keeps
        // rollback from inheriting the cancelled replacement request.
        let cancelled = error == "__CANCELLED__" || check_load_cancel(cancel).is_err();
        let name = short_model_name(&config.model_path);
        emit_load_progress("starting", &name, Some(5), "Restoring previous model");
        let rollback_cancel = Arc::new(AtomicBool::new(false));
        let flag = rollback_cancel.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            flag.store(true, Ordering::SeqCst);
        });
        let mut outcome = LoadOutcome::default();
        let restored = self
            .load_runtime(
                config,
                slots,
                Some(&rollback_cancel),
                LoadAttempt::new(mtp, moe),
                &mut outcome,
            )
            .await;
        timer.abort();
        match restored {
            Ok(_) => {
                if let Some(runtime) = self.active.lock().await.as_mut() {
                    runtime.retry_original = original;
                }
                if cancelled || check_load_cancel(cancel).is_err() {
                    Err("__CANCELLED__".into())
                } else {
                    Err(format!("{error}\nPrevious model restored."))
                }
            }
            Err(restore_error) => {
                emit_load_progress(
                    "error",
                    &name,
                    None,
                    format!("Could not restore previous model: {restore_error}"),
                );
                if cancelled || check_load_cancel(cancel).is_err() {
                    Err("__CANCELLED__".into())
                } else {
                    Err(format!(
                        "{error}\nCould not restore previous model: {restore_error}"
                    ))
                }
            }
        }
    }

    async fn replace_runtime_inner(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        cold_load: bool,
    ) -> Result<u16, String> {
        check_load_cancel(cancel)?;
        let mut outcome = LoadOutcome::default();
        let mut suggested_experts = None;
        let mut preventive_moe = None;
        let preventive = cold_load.then_some((&mut suggested_experts, &mut preventive_moe));
        let mut error = match self
            .load_runtime(
                config.clone(),
                slots,
                cancel,
                LoadAttempt {
                    preventive,
                    ..LoadAttempt::new(true, MoeOffload::None)
                },
                &mut outcome,
            )
            .await
        {
            Ok(port) => return Ok(port),
            Err(error) => error,
        };
        // A cancellation should not trigger a potentially expensive recovery.
        if error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
            return Err("__CANCELLED__".into());
        }
        // A failed preflight may have left the original process running.
        if self.active_model().await.is_some() {
            return Err(error);
        }
        if preventive_moe.is_some() {
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                "Preventive expert placement failed. Retrying with normal GPU placement.",
            );
            match self
                .load_runtime(
                    config.clone(),
                    slots,
                    cancel,
                    LoadAttempt::new(true, MoeOffload::None),
                    &mut outcome,
                )
                .await
            {
                Ok(port) => return Ok(port),
                Err(retry_error) => {
                    if retry_error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
                        return Err("__CANCELLED__".into());
                    }
                    error = format!("{error}\nNormal placement retry failed: {retry_error}");
                }
            }
        }
        if outcome.mtp_attempted {
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                "MTP startup failed. Retrying without speculative decoding.",
            );
            match self
                .load_runtime(
                    config.clone(),
                    slots,
                    cancel,
                    LoadAttempt::new(false, MoeOffload::None),
                    &mut outcome,
                )
                .await
            {
                Ok(port) => return Ok(port),
                Err(retry_error) => {
                    if retry_error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
                        return Err("__CANCELLED__".into());
                    }
                    error = format!("{error}\nNon-MTP retry failed: {retry_error}");
                }
            }
        }
        let mut moe_retry_config = config.clone();
        if let Some(retry) = memory_retry_config(&config, outcome.gpu_oom) {
            moe_retry_config = retry.clone();
            check_load_cancel(cancel)?;
            emit_load_progress(
                "starting",
                &short_model_name(&config.model_path),
                Some(10),
                format!(
                    "GPU memory exhausted. Retrying once with microbatch {} instead of {}.",
                    retry.ubatch_size, config.ubatch_size
                ),
            );
            match self
                .load_runtime(
                    retry,
                    slots,
                    cancel,
                    LoadAttempt::new(false, MoeOffload::None),
                    &mut outcome,
                )
                .await
            {
                Ok(port) => {
                    if let Some(runtime) = self.active.lock().await.as_mut() {
                        runtime.retry_original = Some(config);
                    }
                    return Ok(port);
                }
                Err(retry_error) => {
                    if retry_error == "__CANCELLED__" || check_load_cancel(cancel).is_err() {
                        return Err("__CANCELLED__".into());
                    }
                    error = format!("{error}\nReduced-microbatch retry failed: {retry_error}");
                }
            }
        }
        // Bound recovery to one partial and one full expert offload attempt.
        if outcome.gpu_oom && config.gpu_layers == super::GPU_LAYERS_AUTO {
            // Keep the model stable across budget calculation and all recovery attempts.
            match crate::models::lock_model_use(Path::new(&config.model_path), false) {
                Ok(_recovery_model_lock) => {
                    let metadata_path = std::path::PathBuf::from(&config.model_path);
                    let eligible = wait_or_cancel(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                super::gguf_metadata::expert_shard_paths(&metadata_path)
                                    .and_then(|paths| {
                                        super::gguf_metadata::read_metadata(paths.first()?)
                                    })
                                    .and_then(|m| m.expert_count.zip(m.expert_used_count))
                                    .is_some_and(|(total, used)| used > 0 && used <= total)
                            })
                            .await
                            .unwrap_or(false)
                        },
                        cancel,
                    )
                    .await?;
                    if eligible {
                        let hardware = wait_or_cancel(
                            async {
                                tokio::task::spawn_blocking(
                                    crate::hardware::detect_hardware_profile,
                                )
                                .await
                                .ok()
                            },
                            cancel,
                        )
                        .await?;
                        // Shared-memory systems cannot gain physical capacity merely by
                        // moving weights to CPU. Prefer a smaller placement change.
                        let shared = hardware
                            .as_ref()
                            .is_none_or(|h| h.shared_memory_likely || h.gpus.len() != 1);
                        let available_ram = hardware.as_ref().and_then(|h| h.available_ram_mb);
                        let path = std::path::PathBuf::from(&config.model_path);
                        let expert_storage = wait_or_cancel(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    super::gguf_metadata::aggregate_expert_storage(&path)
                                })
                                .await
                                .ok()
                                .flatten()
                            },
                            cancel,
                        )
                        .await?;
                        let budgeted = available_ram.and_then(|ram| {
                            super::gguf_metadata::routed_layers_within_host_budget(
                                expert_storage.as_ref()?,
                                ram,
                                shared,
                            )
                        });
                        let caps =
                            wait_or_cancel(runtime_capabilities(&config.binary_path), cancel)
                                .await?;
                        let total_layers = expert_storage
                            .as_ref()
                            .and_then(|layers| u64::try_from(layers.len()).ok());
                        let modes = compatible_moe_recovery_modes(
                            &caps,
                            shared,
                            available_ram,
                            budgeted,
                            total_layers,
                            suggested_experts,
                        );
                        if !modes.is_empty() {
                            emit_load_progress(
                                "starting",
                                &short_model_name(&config.model_path),
                                Some(10),
                                "GPU memory exhausted. Retrying with CPU expert offload.",
                            );
                        }
                        for mode in modes {
                            if config == moe_retry_config && preventive_moe == Some(mode) {
                                continue;
                            }
                            check_load_cancel(cancel)?;
                            let mut recovery_outcome = LoadOutcome::default();
                            match self
                                .load_runtime(
                                    moe_retry_config.clone(),
                                    slots,
                                    cancel,
                                    LoadAttempt {
                                        recovery_storage: Some(&expert_storage),
                                        ..LoadAttempt::new(false, mode)
                                    },
                                    &mut recovery_outcome,
                                )
                                .await
                            {
                                Ok(port) => {
                                    if let Some(runtime) = self.active.lock().await.as_mut() {
                                        runtime.retry_original = Some(config.clone());
                                    }
                                    return Ok(port);
                                }
                                Err(retry_error) => {
                                    if retry_error == "__CANCELLED__"
                                        || check_load_cancel(cancel).is_err()
                                    {
                                        return Err("__CANCELLED__".into());
                                    }
                                    error =
                                        format!("{error}\nCPU expert offload retry: {retry_error}");
                                    // Only escalate placement after another GPU OOM, or when
                                    // the current mode is unsupported (full-only runtimes).
                                    if !recovery_outcome.gpu_oom
                                        && !recovery_outcome.moe_unsupported
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                Err(lock_error) => {
                    error = format!("{error}\nCPU expert offload preflight: {lock_error}");
                }
            }
        }
        Err(error)
    }

    /// Return the most recent periodic measurement, without starting another
    /// OS probe for every UI or headless client.
    pub(crate) async fn runtime_memory_sample(&self) -> Option<RuntimeMemorySample> {
        let mut active = self.active.try_lock().ok()?;
        let runtime = active.as_mut()?;
        if !matches!(runtime.child.try_wait(), Ok(None)) {
            return None;
        }
        let (measured_at, sample) = runtime.memory_history.latest.as_ref()?;
        if measured_at.elapsed() > MEMORY_SAMPLE_MAX_AGE {
            return None;
        }
        // Inference counters are updated on completion, independently of OS probes.
        let mut sample = sample.clone();
        sample.last_speculative = runtime.memory_history.last_speculative.clone();
        sample.speculative_totals = runtime.memory_history.speculative_totals.clone();
        sample.mtp_observations = runtime.memory_history.mtp_observations.clone();
        sample.generation_totals = runtime.memory_history.generation_totals.clone();
        sample.prefill_totals = runtime.memory_history.prefill_totals.clone();
        Some(sample)
    }

    pub(crate) async fn active_model(&self) -> Option<(String, u32)> {
        self.active.lock().await.as_mut().and_then(|current| {
            matches!(current.child.try_wait(), Ok(None)).then(|| {
                (
                    short_model_name(&current.config.model_path),
                    current.config.context_size,
                )
            })
        })
    }

    pub async fn ensure_loaded(&self, config: ModelLoadConfig) -> Result<u16, String> {
        self.ensure_loaded_cancellable(config, None).await
    }

    pub async fn ensure_loaded_cancellable(
        &self,
        config: ModelLoadConfig,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<u16, String> {
        Ok(self.lease(config, None, cancel).await?.port)
    }

    /// Hold a runtime lease for the full lifetime of a non-agent request or
    /// workflow node. A bare port from ensure_loaded is not a lifetime guard.
    pub(crate) async fn lease_for_request(
        &self,
        config: ModelLoadConfig,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<RuntimeLease<'_>, String> {
        self.lease(config, None, cancel).await
    }

    pub async fn lease_for_agent(
        &self,
        config: ModelLoadConfig,
        parallelism: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RuntimeLease<'_>, String> {
        self.lease(config, Some(parallelism), Some(cancel)).await
    }

    async fn lease(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<RuntimeLease<'_>, String> {
        // Cancellation is safe while waiting for locks, but must not drop the
        // load future once it starts changing the child process.
        let _admission = wait_or_cancel(self.admission.lock(), cancel).await?;
        let shared = wait_or_cancel(self.leases.read(), cancel).await?;
        let compatible_port = self.active.lock().await.as_mut().and_then(|current| {
            ((current.config == config || current.retry_original.as_ref() == Some(&config))
                && slots_compatible(current.slots, current.shared_context.is_some(), slots)
                && matches!(current.child.try_wait(), Ok(None)))
            .then_some(current.port)
        });
        check_load_cancel(cancel)?;
        if let Some(port) = compatible_port {
            return Ok(RuntimeLease {
                port,
                _guard: shared,
            });
        }
        drop(shared);
        let exclusive = wait_or_cancel(self.leases.write(), cancel).await?;
        let port = self.replace_runtime(config, slots, cancel).await?;
        Ok(RuntimeLease {
            port,
            _guard: RwLockWriteGuard::downgrade(exclusive),
        })
    }

    async fn load_runtime(
        &self,
        config: ModelLoadConfig,
        slots: Option<u32>,
        cancel: Option<&Arc<AtomicBool>>,
        attempt: LoadAttempt<'_>,
        outcome: &mut LoadOutcome,
    ) -> Result<u16, String> {
        let LoadAttempt {
            allow_mtp,
            moe: mut cpu_moe_retry,
            recovery_storage,
            preventive: preventive_config,
        } = attempt;
        *outcome = LoadOutcome::default();
        check_load_cancel(cancel)?;
        let client = local_client()?;
        let extra_args = validated_extra_args(&config.extra_args)?;
        // Acquire shared file locks before checking paths and keep them while
        // llama.cpp has the model mapped. Deletion/replacement uses exclusive locks.
        let mut model_file_locks = vec![crate::models::lock_model_use(
            Path::new(&config.model_path),
            false,
        )?];
        if let Some(projector) = config.mmproj_path.as_deref() {
            model_file_locks.push(crate::models::lock_model_use(Path::new(projector), false)?);
        }
        // Validate before stopping a currently working model.
        let model_file = validate_model_files(&config.model_path, config.mmproj_path.as_deref())?;
        // Reserve a candidate port before disrupting the current runtime.
        let port = pick_free_port()?;

        // Capability discovery is read-only and can be cancelled before the old
        // runtime is disturbed.
        let capabilities =
            wait_or_cancel(runtime_capabilities(&config.binary_path), cancel).await?;
        // Never put secrets in command-line arguments. The private key file
        // lives only through startup; llama-server reads its contents at launch.
        let (api_key, api_key_file) = if capabilities.api_key_file {
            let (key, file) = local_api_key_file()?;
            (Some(key), Some(file))
        } else {
            (None, None)
        };
        // Native fitting remains responsible for placement. Initial cold-load
        // estimates may suggest expert placement but never change compute buffers.
        if allow_mtp
            && config.gpu_layers == super::GPU_LAYERS_AUTO
            && cpu_moe_retry == MoeOffload::None
        {
            let path = std::path::PathBuf::from(&model_file);
            let projector = config.mmproj_path.clone();
            let context_tokens = u64::from(config.context_size);
            let sequences = slots.map(|n| {
                if n == 0 && capabilities.unified_context {
                    2
                } else {
                    u64::from(n.max(1))
                }
            });
            let cache_k = config.cache_type_k.trim().to_owned();
            let cache_v = config.cache_type_v.trim().to_owned();
            let can_suggest_experts = preventive_config.is_some()
                && capabilities.n_cpu_moe
                && config.mmproj_path.is_none();
            let pressure = wait_or_cancel(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let mut bytes = super::gguf_metadata::model_file_storage_bytes(&path)?;
                        if let Some(projector) = projector.as_deref() {
                            bytes = bytes.checked_add(crate::models::gguf_weight_bytes(
                                Path::new(projector),
                            )?)?;
                        }
                        let context = super::gguf_metadata::read_metadata(&path).and_then(|m| {
                            if cache_k.is_empty() || cache_v.is_empty() || context_tokens == 0 {
                                return None;
                            }
                            if let Some(n) = sequences {
                                m.context_storage_bytes(context_tokens, n, &cache_k, &cache_v)
                            } else if m.nextn_predict_layers.is_none() {
                                // Dense KV depends on total context, not on the unknown default slot count.
                                m.kv_bytes_per_token(&cache_k, &cache_v)?
                                    .checked_mul(context_tokens)
                            } else {
                                None
                            }
                        });
                        let bytes = match context {
                            Some(context) => bytes.checked_add(context)?,
                            None => bytes,
                        };
                        let hardware = crate::hardware::detect_hardware_profile();
                        let (available, measured_dedicated) = initial_hardware_budget(&hardware)?;
                        let pressure = initial_storage_pressure(bytes, available)?;
                        let suggested = if pressure
                            && can_suggest_experts
                            && measured_dedicated
                            && context.is_some()
                        {
                            (|| {
                                let host = hardware.available_ram_mb?;
                                let shortfall = initial_storage_shortfall(bytes, available)?;
                                let layers = super::gguf_metadata::aggregate_expert_storage(&path)?;
                                suggested_expert_prefix(&layers, shortfall, host)
                            })()
                        } else {
                            None
                        };
                        Some((pressure, suggested))
                    })
                    .await
                    .ok()
                    .flatten()
                },
                cancel,
            )
            .await?;
            if let Some((true, suggested)) = pressure {
                emit_load_progress("starting", &short_model_name(&config.model_path), Some(5),
                    "Model and estimated context storage may approach available memory. Automatic placement may be needed.");
                if let Some(layers) = suggested {
                    emit_load_progress(
                        "starting",
                        &short_model_name(&config.model_path),
                        Some(5),
                        format!(
                            "Estimated CPU expert placement candidate: {layers} initial layers."
                        ),
                    );
                }
                if let Some((expert_candidate, attempted_placement)) = preventive_config {
                    *expert_candidate = suggested;
                    if let Some(mode) = preventive_expert_mode(&capabilities, suggested) {
                        cpu_moe_retry = mode;
                        *attempted_placement = Some(mode);
                        emit_load_progress(
                            "starting",
                            &short_model_name(&config.model_path),
                            Some(5),
                            "Native fitting unavailable. Applying budgeted CPU expert placement.",
                        );
                    }
                }
            }
        }
        let shared_context = slots == Some(0) && capabilities.unified_context;
        let gpu_args = gpu_args_for_placement(config.gpu_layers, &capabilities, cpu_moe_retry)?;
        let moe_args = if cpu_moe_retry == MoeOffload::None {
            Vec::new()
        } else {
            let metadata = super::gguf_metadata::read_metadata(Path::new(&model_file))
                .ok_or("MoE metadata unavailable")?;
            moe_offload_args(cpu_moe_retry, &capabilities, &metadata).ok_or_else(|| {
                outcome.moe_unsupported = true;
                "Requested CPU expert offload unavailable for this model or runtime"
            })?
        };
        let moe_requested_cpu_layers = if cpu_moe_retry == MoeOffload::None {
            Some(0)
        } else {
            moe_args
                .windows(2)
                .find(|pair| pair[0] == "--n-cpu-moe")
                .and_then(|pair| pair[1].parse::<u64>().ok())
        };
        let moe_requested_expert_weight_bytes = if cpu_moe_retry == MoeOffload::None {
            Some(0)
        } else if let Some(storage) = recovery_storage {
            storage.as_ref().and_then(|layers| {
                let count = if cpu_moe_retry == MoeOffload::Full {
                    layers.len() as u64
                } else {
                    moe_requested_cpu_layers?
                };
                super::gguf_metadata::routed_prefix_storage_bytes(layers, count)
            })
        } else {
            let path = std::path::PathBuf::from(&model_file);
            let requested = moe_requested_cpu_layers;
            let full = cpu_moe_retry == MoeOffload::Full;
            wait_or_cancel(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let layers = super::gguf_metadata::aggregate_expert_storage(&path)?;
                        let count = if full {
                            layers.len() as u64
                        } else {
                            requested?
                        };
                        super::gguf_metadata::routed_prefix_storage_bytes(&layers, count)
                    })
                    .await
                    .ok()
                    .flatten()
                },
                cancel,
            )
            .await?
        };
        let mut guard = self.active.lock().await;
        check_load_cancel(cancel)?;
        let target_name = short_model_name(&config.model_path);

        if let Some(ref mut current) = *guard {
            let prev_name = short_model_name(&current.config.model_path);
            emit_load_progress(
                "unloading",
                &prev_name,
                Some(5),
                format!("Unloading {prev_name} from VRAM…"),
            );
            if let Err(error) = current.child.kill().await {
                if !matches!(current.child.try_wait(), Ok(Some(_))) {
                    return Err(format!("Could not stop previous model: {error}"));
                }
            }
            current
                .child
                .wait()
                .await
                .map_err(|e| format!("Could not reap previous model: {e}"))?;
            *guard = None;
        }

        if check_load_cancel(cancel).is_err() {
            emit_load_progress("cancelled", &target_name, None, "Model loading cancelled");
            return Err("__CANCELLED__".into());
        }
        emit_load_progress(
            "starting",
            &target_name,
            Some(10),
            format!("Starting llama-server for {target_name}…"),
        );

        let mut cmd = Command::new(&config.binary_path);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);
        cmd.args([
            "--model",
            model_file.as_str(),
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--ctx-size",
            &config.context_size.to_string(),
            "--jinja",
        ]);
        // A per-start alias lets us distinguish our child from a different
        // HTTP listener that acquired the released ephemeral port.
        let mut model_id = if capabilities.model_alias {
            let alias = format!("loors-{}", runtime_random_token()?);
            cmd.args(["--alias", alias.as_str()]);
            alias
        } else {
            model_file.clone()
        };
        if let Some(file) = api_key_file.as_ref() {
            cmd.arg("--api-key-file").arg(file.path());
        } else {
            emit_load_progress("starting", &target_name, Some(10),
                "Legacy runtime does not support private API key files; local endpoint is not authenticated.");
        }
        cmd.args(gpu_args);
        if !moe_args.is_empty() {
            cmd.args(&moe_args);
            emit_load_progress(
                "starting",
                &target_name,
                Some(10),
                "Starting with MoE expert weights in CPU memory",
            );
        }
        if cpu_moe_retry == MoeOffload::None
            && allow_mtp
            && capabilities.mtp
            && config.mmproj_path.is_none()
            && slots.is_none_or(|n| n == 1)
            && super::gguf_metadata::read_metadata(Path::new(&model_file))
                .is_some_and(|m| mtp_eligible(&capabilities, &m, slots, false))
        {
            cmd.args(["--spec-type", "draft-mtp"]);
            // Some llama-server versions choose multiple slots by default.
            // MTP is currently admitted only for single-slot runtimes.
            if slots.is_none() {
                cmd.args(["--parallel", "1"]);
            }
            outcome.mtp_attempted = true;
            emit_load_progress(
                "starting",
                &target_name,
                Some(10),
                "Enabling native MTP speculative decoding",
            );
        }
        if config.gpu_layers == super::GPU_LAYERS_AUTO && cpu_moe_retry == MoeOffload::None {
            let message = if capabilities.auto_gpu_layers && capabilities.fit {
                "Automatically fitting GPU layers using llama.cpp"
            } else {
                "Native GPU fitting unavailable; using legacy GPU layer setting"
            };
            emit_load_progress("starting", &target_name, Some(10), message);
        }
        if config.flash_attn {
            cmd.args(["--flash-attn", "on"]);
        } else {
            cmd.args(["--flash-attn", "off"]);
        }
        if !config.cache_type_k.trim().is_empty() {
            cmd.args(["--cache-type-k", config.cache_type_k.trim()]);
        }
        if !config.cache_type_v.trim().is_empty() {
            cmd.args(["--cache-type-v", config.cache_type_v.trim()]);
        }
        if config.batch_size > 0 {
            cmd.args(["-b", &config.batch_size.to_string()]);
        }
        if config.ubatch_size > 0 {
            cmd.args(["-ub", &config.ubatch_size.to_string()]);
        }
        if config.threads > 0 {
            cmd.args(["-t", &config.threads.to_string()]);
        }
        if config.mlock {
            cmd.arg("--mlock");
        }
        if config.no_mmap {
            cmd.arg("--no-mmap");
        }
        cmd.args(extra_args);
        if slots == Some(0) {
            let message = if shared_context {
                "Using a shared context window for concurrent agent requests"
            } else {
                "Unified context unavailable; agent requests will run one at a time"
            };
            emit_load_progress("starting", &target_name, Some(10), message);
        }
        if let Some(slots) = slots {
            let parallelism = if shared_context { 2 } else { slots.max(1) };
            cmd.args(["--parallel", &parallelism.to_string(), "--cont-batching"]);
            if shared_context {
                cmd.args(["--kv-unified", "--no-context-shift"]);
            }
        }
        if let Some(ref mmproj) = config.mmproj_path {
            cmd.args(["--mmproj", mmproj]);
        }
        cmd.stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            emit_load_progress("error", &target_name, None, "Could not start llama-server");
            format!(
                "No se pudo arrancar llama-server ({}): {e}",
                config.binary_path
            )
        })?;

        let progress_gate = LoadProgressGate::new();
        let stderr_tail = Arc::new(std::sync::Mutex::new(StartupDiagnostics::default()));
        let mut stderr_reader = if let Some(stderr) = child.stderr.take() {
            let gate = progress_gate.0.clone();
            let tail_clone = stderr_tail.clone();
            let model_for_log = target_name.clone();
            Some(tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut reader = stderr;
                let mut buf = [0u8; 512];
                let mut pending_line = BoundedStderrLine::default();
                let mut dot_count: u32 = 0;
                let mut last_pct: u8 = 10;

                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let chunk = &buf[..n];
                    // llama.cpp prints progress dots '.' during tensor loading
                    let dots_in_chunk = chunk.iter().filter(|&&byte| byte == b'.').count() as u32;
                    if dots_in_chunk > 0 && last_pct < 82 {
                        dot_count = dot_count.saturating_add(dots_in_chunk);
                        // Typical GGUF load prints ~40-80 dots; ease smoothly 16% -> 82%
                        let next_pct = (16 + ((dot_count.min(66)) as u8)).min(82);
                        if next_pct > last_pct {
                            last_pct = next_pct;
                            emit_stderr_progress(
                                &gate,
                                &model_for_log,
                                last_pct,
                                format!("Loading tensors to GPU ({last_pct}%)…"),
                            );
                        }
                    }

                    for &byte in chunk {
                        let Some(line) = pending_line.push(byte) else {
                            continue;
                        };
                        let lower = line.to_lowercase();
                        if lower.contains("llama_model_loader") && last_pct < 16 {
                            last_pct = 16;
                            emit_stderr_progress(
                                &gate,
                                &model_for_log,
                                last_pct,
                                "Reading GGUF metadata…",
                            );
                        } else if lower.contains("offloaded")
                            && lower.contains("layers")
                            && last_pct < 85
                        {
                            last_pct = 85;
                            emit_stderr_progress(
                                &gate,
                                &model_for_log,
                                last_pct,
                                format!("Layers offloaded to GPU ({last_pct}%)…"),
                            );
                        } else if (lower.contains("kv_cache")
                            || lower.contains("create_context")
                            || lower.contains("graph_reserve"))
                            && last_pct < 92
                        {
                            last_pct = 92;
                            emit_stderr_progress(
                                &gate,
                                &model_for_log,
                                last_pct,
                                "Allocating KV cache and context…",
                            );
                        } else if (lower.contains("warming up")
                            || lower.contains("server is listening")
                            || lower.contains("model loaded"))
                            && last_pct < 97
                        {
                            last_pct = 97;
                            emit_stderr_progress(
                                &gate,
                                &model_for_log,
                                last_pct,
                                "Finalizing initialization…",
                            );
                        }

                        if let Ok(mut diagnostics) = tail_clone.lock() {
                            diagnostics.record(line);
                        }
                    }
                }
                if let Some(line) = pending_line.finish() {
                    if let Ok(mut diagnostics) = tail_clone.lock() {
                        diagnostics.record(line);
                    }
                }
            }))
        } else {
            None
        };

        let health_url = format!("http://127.0.0.1:{port}/health");
        let mut ready = false;
        // Allow up to 180 seconds for large GGUF models and first-time Vulkan/CUDA shader compilation,
        // polling every 100ms so user cancellation stops loading immediately.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        while tokio::time::Instant::now() < deadline {
            if check_load_cancel(cancel).is_err() {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                progress_gate.close();
                finish_startup_diagnostics(&mut stderr_reader).await;
                let (clean_tail, hint, retryable) = stderr_tail
                    .lock()
                    .map(|b| (b.report(), b.hint(), b.retryable_gpu_oom()))
                    .unwrap_or_default();
                // Only a terminated process with explicit GPU OOM evidence
                // is eligible. A health timeout alone never triggers a retry.
                outcome.gpu_oom = retryable && !status.success();
                emit_load_progress(
                    "error",
                    &target_name,
                    None,
                    if hint.is_empty() {
                        format!("Error loading {target_name}")
                    } else {
                        hint.to_owned()
                    },
                );
                return Err(format!(
                    "llama-server exited unexpectedly while loading the model (code {:?}).\n{clean_tail}",
                    status.code()
                ));
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let response = wait_or_cancel(
                authenticate_local(client.get(&health_url), api_key.as_deref())
                    .timeout(remaining.min(Duration::from_secs(2)))
                    .send(),
                cancel,
            )
            .await;
            match response {
                Err(_) => break,
                Ok(Ok(resp)) if resp.status().is_success() => {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let matched = wait_or_cancel(
                        async {
                            let response = authenticate_local(
                                client.get(format!("http://127.0.0.1:{port}/v1/models")),
                                api_key.as_deref(),
                            )
                            .timeout(remaining.min(Duration::from_secs(2)))
                            .send()
                            .await
                            .ok()?;
                            let models = bounded_tokenizer_json(response).await?;
                            runtime_reported_model_id(&models, &model_id, capabilities.model_alias)
                                .map(str::to_owned)
                        },
                        cancel,
                    )
                    .await;
                    if matched.is_err() {
                        break;
                    }
                    if let Ok(Some(reported)) = matched {
                        if matches!(child.try_wait(), Ok(None)) {
                            model_id = reported;
                            ready = true;
                            break;
                        }
                    }
                }
                _ => {}
            }
            if wait_or_cancel(
                tokio::time::sleep_until(
                    (tokio::time::Instant::now() + Duration::from_millis(100)).min(deadline),
                ),
                cancel,
            )
            .await
            .is_err()
            {
                break;
            }
        }

        progress_gate.close();
        if check_load_cancel(cancel).is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            emit_load_progress(
                "cancelled",
                &target_name,
                None,
                format!("Cancelled loading {target_name}"),
            );
            return Err("__CANCELLED__".into());
        }
        if !ready {
            let _ = child.kill().await;
            let _ = child.wait().await;
            finish_startup_diagnostics(&mut stderr_reader).await;
            let (tail, hint) = stderr_tail
                .lock()
                .map(|b| (b.report(), b.hint()))
                .unwrap_or_default();
            emit_load_progress(
                "error",
                &target_name,
                None,
                if hint.is_empty() {
                    format!("Timeout loading {target_name}")
                } else {
                    hint.to_owned()
                },
            );
            return Err(format!(
                "Timeout (180s) waiting for llama-server to load the GGUF model.\n{tail}"
            ));
        }

        // Dropping the join handle detaches the reader; stderr must continue
        // draining for the entire lifetime of the running server.
        drop(stderr_reader);
        emit_load_progress(
            "ready",
            &target_name,
            Some(100),
            format!("{target_name} ready"),
        );

        let identity = Arc::new(());
        *guard = Some(ActiveRuntime {
            identity: identity.clone(),
            model_id,
            api_key,
            shared_context: shared_context
                .then(|| Arc::new(Semaphore::new(config.context_size as usize))),
            config,
            slots,
            port,
            child,
            _model_file_locks: model_file_locks,
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: cpu_moe_retry,
            moe_requested_cpu_layers,
            moe_requested_expert_weight_bytes,
            mtp_enabled: outcome.mtp_attempted,
            memory_history: RuntimeMemoryHistory::default(),
        });
        self.monitor_memory(identity.clone());
        self.monitor_runtime(identity);
        Ok(port)
    }

    // Sampling is independent of the idle watchdog and UI polling. It can
    // observe busy runtimes without acquiring admission or inference leases.
    fn monitor_memory(&self, identity: Arc<()>) {
        let weak = Arc::downgrade(&self.active);
        tokio::spawn(async move {
            loop {
                let Some(active) = weak.upgrade() else {
                    break;
                };
                let pid = {
                    let mut guard = active.lock().await;
                    let Some(runtime) = guard.as_mut() else {
                        break;
                    };
                    if !Arc::ptr_eq(&runtime.identity, &identity)
                        || !matches!(runtime.child.try_wait(), Ok(None))
                    {
                        break;
                    }
                    let Some(pid) = runtime.child.id() else {
                        break;
                    };
                    pid
                };
                drop(active);
                let measured = tokio::task::spawn_blocking(move || {
                    let memory = sample_process_memory(pid)?;
                    Some((
                        memory,
                        crate::hardware::macos_process_footprint(pid),
                        crate::hardware::amd_process_memory(pid),
                        crate::hardware::nvidia_process_memory(pid),
                        crate::hardware::windows_gpu_process_memory(pid),
                    ))
                })
                .await
                .ok()
                .flatten();
                let Some(active) = weak.upgrade() else {
                    break;
                };
                {
                    let mut guard = active.lock().await;
                    let Some(runtime) = guard.as_mut() else {
                        break;
                    };
                    if !Arc::ptr_eq(&runtime.identity, &identity)
                        || runtime.child.id() != Some(pid)
                        || !matches!(runtime.child.try_wait(), Ok(None))
                    {
                        break;
                    }
                    if let Some((
                        (resident_bytes, virtual_bytes),
                        macos_physical_footprint_bytes,
                        amd_gpu_memory,
                        nvidia_gpu_memory,
                        windows_gpu_memory,
                    )) = measured
                    {
                        runtime.memory_history.peaks.observe(
                            resident_bytes,
                            virtual_bytes,
                            macos_physical_footprint_bytes,
                            amd_gpu_memory.as_ref(),
                            &nvidia_gpu_memory,
                            &windows_gpu_memory,
                        );
                        runtime.memory_history.latest = Some((
                            tokio::time::Instant::now(),
                            RuntimeMemorySample {
                                model_path: runtime.config.model_path.clone(),
                                pid,
                                resident_bytes,
                                virtual_bytes,
                                macos_physical_footprint_bytes,
                                amd_gpu_memory,
                                nvidia_gpu_memory,
                                windows_gpu_memory,
                                context_size: runtime.config.context_size,
                                effective_ubatch_size: runtime.config.ubatch_size,
                                memory_retry_used: runtime.retry_original.is_some()
                                    || runtime.moe_offload != MoeOffload::None,
                                mtp_enabled: runtime.mtp_enabled,
                                moe_offload_mode: runtime.moe_offload.label(),
                                moe_requested_cpu_layers: runtime.moe_requested_cpu_layers,
                                moe_requested_expert_weight_bytes: runtime
                                    .moe_requested_expert_weight_bytes,
                                last_speculative: runtime.memory_history.last_speculative.clone(),
                                speculative_totals: runtime
                                    .memory_history
                                    .speculative_totals
                                    .clone(),
                                mtp_observations: runtime.memory_history.mtp_observations.clone(),
                                generation_totals: runtime.memory_history.generation_totals.clone(),
                                prefill_totals: runtime.memory_history.prefill_totals.clone(),
                                peaks: runtime.memory_history.peaks.clone(),
                            },
                        ));
                    } else {
                        runtime.memory_history.latest = None;
                    }
                }
                drop(active);
                // One probe at a time; no catch-up burst if a driver is slow.
                tokio::time::sleep(MEMORY_SAMPLE_INTERVAL).await;
            }
        });
    }

    // The watcher owns no strong reference to the manager or model locks.
    // Its identity check prevents an old child from clearing a newer runtime.
    fn monitor_runtime(&self, identity: Arc<()>) {
        let active = Arc::downgrade(&self.active);
        let leases = Arc::downgrade(&self.leases);
        let admission = Arc::downgrade(&self.admission);
        tokio::spawn(async move {
            let mut watchdog = IdleRuntimeWatchdog::new();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(active) = active.upgrade() else {
                    break;
                };
                let mut guard = active.lock().await;
                let Some(runtime) = guard.as_mut() else {
                    break;
                };
                if !Arc::ptr_eq(&runtime.identity, &identity) {
                    break;
                }
                if let Ok(Some(status)) = runtime.child.try_wait() {
                    let name = short_model_name(&runtime.config.model_path);
                    *guard = None;
                    emit_load_progress(
                        "crashed",
                        &name,
                        None,
                        format!("llama-server exited unexpectedly: {status}"),
                    );
                    break;
                }
                let port = runtime.port;
                let api_key = runtime.api_key.clone();
                drop(guard);

                let Some(leases) = leases.upgrade() else {
                    break;
                };
                let Some(admission) = admission.upgrade() else {
                    break;
                };
                // Preserve the normal lock order. Never interrupt a generation
                // or delay an already queued model switch to run a health probe.
                let Ok(_admission) = admission.try_lock() else {
                    watchdog.busy();
                    continue;
                };
                let Ok(_idle) = leases.try_write() else {
                    watchdog.busy();
                    continue;
                };
                if !watchdog.probe_due() {
                    continue;
                }
                let Ok(client) = local_client() else {
                    continue;
                };
                // Any HTTP response proves the listener is responsive; a 503
                // may indicate server work continuing after request cancellation.
                let responsive = authenticate_local(
                    client.get(format!("http://127.0.0.1:{port}/health")),
                    api_key.as_deref(),
                )
                .timeout(Duration::from_secs(2))
                .send()
                .await
                .is_ok();
                if !watchdog.record_probe(responsive) {
                    continue;
                }

                let mut guard = active.lock().await;
                let Some(runtime) = guard.as_mut() else {
                    break;
                };
                if !Arc::ptr_eq(&runtime.identity, &identity) {
                    break;
                }
                let name = short_model_name(&runtime.config.model_path);
                // Still holding the idle lease; no new request can enter
                // between the failed probe and the termination.
                if runtime.child.kill().await.is_err()
                    && !matches!(runtime.child.try_wait(), Ok(Some(_)))
                {
                    watchdog.busy();
                    continue;
                }
                *guard = None;
                emit_load_progress("crashed", &name, None,
                    "llama-server did not respond to three idle health probes; the model will load again on the next request.");
                break;
            }
        });
    }

    pub async fn shutdown(&self) {
        let _exclusive = self.leases.write().await;
        let mut guard = self.active.lock().await;
        if let Some(ref mut current) = *guard {
            let prev_name = short_model_name(&current.config.model_path);
            emit_load_progress(
                "unloading",
                &prev_name,
                Some(50),
                format!("Unloading {prev_name} from VRAM…"),
            );
            if let Err(error) = current.child.kill().await {
                if !matches!(current.child.try_wait(), Ok(Some(_))) {
                    emit_load_progress(
                        "error",
                        &prev_name,
                        None,
                        format!("Could not stop runtime: {error}"),
                    );
                    return;
                }
            }
            if let Err(error) = current.child.wait().await {
                emit_load_progress(
                    "error",
                    &prev_name,
                    None,
                    format!("Could not reap runtime: {error}"),
                );
                return;
            }
            emit_load_progress("unloaded", &prev_name, None, "Runtime stopped");
        }
        *guard = None;
    }

    async fn shared_prompt_tokens(&self, port: u16, body: &Value) -> Option<u32> {
        // The text tokenizer cannot count image embeddings.
        if body["messages"]
            .as_array()?
            .iter()
            .any(|message| message["content"].is_array())
        {
            return None;
        }
        let inputs = prompt_template_inputs(body);
        let key = prompt_count_key(&inputs)?;
        let (identity, api_key) = {
            let mut active = self.active.lock().await;
            let runtime = active.as_mut().filter(|runtime| runtime.port == port)?;
            if !matches!(runtime.child.try_wait(), Ok(None)) {
                return None;
            }
            if let Some(tokens) = runtime.prompt_counts.get(&key) {
                return Some(tokens);
            }
            (runtime.identity.clone(), runtime.api_key.clone())
        };
        let base = format!("http://127.0.0.1:{port}");
        let client = local_client().ok()?;
        let formatted = bounded_tokenizer_json(
            authenticate_local(
                client.post(format!("{base}/apply-template")),
                api_key.as_deref(),
            )
            .timeout(Duration::from_secs(5))
            .json(&inputs)
            .send()
            .await
            .ok()?,
        )
        .await?;
        let prompt = formatted["prompt"].as_str()?;
        let tokenized = bounded_tokenizer_json(
            authenticate_local(client.post(format!("{base}/tokenize")), api_key.as_deref())
                .timeout(Duration::from_secs(5))
                .json(&json!({ "content": prompt, "add_special": true }))
                .send()
                .await
                .ok()?,
        )
        .await?;
        let tokens = tokenized["tokens"].as_array()?;
        if !tokens
            .iter()
            .all(|token| token.as_u64().is_some_and(|n| n <= u32::MAX as u64))
        {
            return None;
        }
        let count = u32::try_from(tokens.len()).ok()?;
        // Never reuse a count from a replaced server, even if its port was
        // assigned to a different model. Failed probes are not cached.
        let mut active = self.active.lock().await;
        let runtime = active
            .as_mut()
            .filter(|runtime| runtime.port == port && Arc::ptr_eq(&runtime.identity, &identity))?;
        if !matches!(runtime.child.try_wait(), Ok(None)) {
            return None;
        }
        runtime.prompt_counts.insert(key, count);
        Some(count)
    }

    /// Ask the running model to render its chat template and tokenize the
    /// resulting text, including tool definitions and reasoning options.
    /// Image embeddings and unsupported tokenizer endpoints remain unknown.
    /// The caller must retain its runtime lease during this request.
    pub(crate) async fn count_chat_prompt(
        &self,
        port: u16,
        messages: &[super::ChatMessage],
        tools: &[Value],
        effort: Option<&str>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Option<u32>, String> {
        check_load_cancel(cancel)?;
        if messages
            .iter()
            .any(|message| !message.image_paths.is_empty())
        {
            return Ok(None);
        }
        let model_id = {
            let active = self.active.lock().await;
            active
                .as_ref()
                .filter(|runtime| runtime.port == port)
                .map(|runtime| runtime.model_id.clone())
                .ok_or("Local model is no longer active")?
        };
        let mut body = json!({
            "model": model_id,
            "messages": messages.iter().map(|message| message.to_openai_json()).collect::<Result<Vec<_>, _>>()?,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }
        apply_reasoning_options(&mut body, effort);
        wait_or_cancel(self.shared_prompt_tokens(port, &body), cancel).await
    }

    pub async fn chat_stream<F>(
        &self,
        port: u16,
        request: ChatRequest,
        cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
        mut on_token: F,
    ) -> Result<ChatResponse, String>
    where
        F: FnMut(bool, &str),
    {
        let (runtime_identity, model_id, api_key) = {
            let mut active = self.active.lock().await;
            let runtime = active
                .as_mut()
                .filter(|runtime| runtime.port == port)
                .ok_or("Local model is no longer active")?;
            if !matches!(runtime.child.try_wait(), Ok(None)) {
                return Err("Local model process is no longer running".into());
            }
            (
                Some(runtime.identity.clone()),
                runtime.model_id.clone(),
                runtime.api_key.clone(),
            )
        };
        let mut last_speculative = None;
        let mut mtp_sample = None;
        let mut generation_sample = None;
        let mut prefill_sample = None;
        let serialized_messages: Vec<Value> = request
            .messages
            .iter()
            .map(|m| m.to_openai_json())
            .collect::<Result<_, _>>()?;

        let mut body = json!({
            "model": model_id,
            "messages": serialized_messages,
            "temperature": request.temperature,
            "stream": true,
            "stream_options": { "include_usage": true },
        });

        if let Some(top_p) = request.top_p {
            body["top_p"] = json!(top_p);
        }
        if let Some(min_p) = request.min_p {
            body["min_p"] = json!(min_p);
        }
        if let Some(rp) = request.repeat_penalty {
            body["repeat_penalty"] = json!(rp);
        }
        if let Some(seed) = request.seed {
            if seed >= 0 {
                body["seed"] = json!(seed);
            }
        }
        if let Some(max_t) = request.max_tokens {
            if max_t > 0 {
                body["max_tokens"] = json!(max_t);
            }
        }
        apply_reasoning_options(&mut body, request.reasoning_effort.as_deref());

        if !request.tools.is_empty() {
            body["tools"] = Value::Array(request.tools);
            body["tool_choice"] = json!("auto");
        }

        let shared_context = self.active.lock().await.as_ref().and_then(|runtime| {
            runtime
                .shared_context
                .as_ref()
                .filter(|_| runtime.port == port)
                .map(|budget| (budget.clone(), runtime.config.context_size))
        });
        let _context_permit = if let Some((budget, capacity)) = shared_context {
            let reserve = async {
                let prompt_tokens = self.shared_prompt_tokens(port, &body).await;
                let output_tokens = request.max_tokens.filter(|&tokens| tokens > 0);
                reserve_shared_context(budget, capacity, prompt_tokens, output_tokens).await
            };
            Some(if let Some(flag) = cancel {
                tokio::select! {
                    biased;
                    _ = wait_until_cancelled(flag) => return Err("__CANCELLED__".into()),
                    permit = reserve => permit?,
                }
            } else {
                reserve.await?
            })
        } else {
            None
        };

        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let post = |body: &Value| {
            let send_fut = authenticate_local(local_client()?.post(&url), api_key.as_deref())
                .json(body)
                .send();
            Ok::<_, String>(send_fut)
        };
        let send_fut = post(&body)?;
        let mut resp = if let Some(flag) = cancel {
            tokio::select! {
                r = send_fut => r.map_err(|e| format!("Error conectando con llama-server embebido: {e}"))?,
                _ = wait_until_cancelled(flag) => {
                    return Err("__CANCELLED__".to_string());
                }
            }
        } else {
            send_fut
                .await
                .map_err(|e| format!("Error conectando con llama-server embebido: {e}"))?
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = wait_or_cancel(
                tokio::time::timeout(Duration::from_secs(5), bounded_http_error(resp)),
                cancel,
            )
            .await?
            .unwrap_or_else(|_| "Error response body timed out".to_owned());
            if !rejects_reasoning_effort(status.as_u16(), &err_body, &body) {
                return Err(format!("llama-server returned HTTP {status}: {err_body}"));
            }
            // The chat template has its own effort levels (Qwen4: low, high, xhigh). The thinking
            // budget still bounds the reasoning, so repeat the request without the level.
            if let Some(map) = body.as_object_mut() {
                map.remove("reasoning_effort");
            }
            let retry = post(&body)?;
            resp = if let Some(flag) = cancel {
                tokio::select! {
                    r = retry => r.map_err(|e| format!("Error conectando con llama-server embebido: {e}"))?,
                    _ = wait_until_cancelled(flag) => return Err("__CANCELLED__".to_string()),
                }
            } else {
                retry
                    .await
                    .map_err(|e| format!("Error conectando con llama-server embebido: {e}"))?
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let err_body = wait_or_cancel(
                    tokio::time::timeout(Duration::from_secs(5), bounded_http_error(resp)),
                    cancel,
                )
                .await?
                .unwrap_or_else(|_| "Error response body timed out".to_owned());
                return Err(format!("llama-server returned HTTP {status}: {err_body}"));
            }
        }

        let mut stream = resp.bytes_stream();
        let mut line_buf: Vec<u8> = Vec::new();
        let mut full_content = String::new();
        let mut tool_acc: BTreeMap<usize, ToolCallParts> = BTreeMap::new();
        let mut finish_reason: Option<String> = None;
        let mut received_done = false;
        let mut generated_bytes = 0usize;
        let mut watchdog = GenerationWatchdog::new(tokio::time::Instant::now());
        let (
            mut tokens_per_second,
            mut prefill_ms,
            mut generation_ms,
            mut prompt_tokens,
            mut completion_tokens,
        ) = (None, None, None, None, None);

        'stream: loop {
            if let Some(flag) = cancel {
                if flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("__CANCELLED__".to_string());
                }
            }

            let next_item = watchdog.next(stream.next(), cancel).await?;

            let Some(chunk_res) = next_item else {
                break;
            };
            let chunk = chunk_res.map_err(|e| format!("Error leyendo stream de tokens: {e}"))?;
            // Process one line at a time, even if a transport chunk contains
            // many events. Never accumulate an unbounded unterminated line.
            for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
                check_load_cancel(cancel)?;
                watchdog.check(tokio::time::Instant::now())?;
                let Some(raw) = take_sse_piece(&mut line_buf, piece)? else {
                    continue;
                };
                let raw_line = raw.trim();

                let Some(data) = raw_line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    received_done = true;
                    break 'stream;
                }

                let parsed = serde_json::from_str::<Value>(data)
                    .map_err(|_| "Invalid JSON event in llama-server SSE stream")?;
                if parsed.get("error").is_some_and(|error| !error.is_null()) {
                    return Err("llama-server reported an error during generation".into());
                }
                if let Some(t) = parsed.get("timings") {
                    last_speculative = speculative_sample(t).or(last_speculative);
                    if let Some(sample) = mtp_timing_sample(t) {
                        mtp_sample = Some(sample);
                    }
                    if let Some((tokens, ms)) = t
                        .get("prompt_n")
                        .and_then(Value::as_u64)
                        .zip(valid_timing(t.get("prompt_ms")))
                    {
                        if tokens > 0 && ms > 0.0 {
                            prefill_sample = Some((tokens, ms));
                        }
                    }
                    if let Some((tokens, ms)) = t
                        .get("predicted_n")
                        .and_then(Value::as_u64)
                        .zip(valid_timing(t.get("predicted_ms")))
                    {
                        if tokens > 0 && ms > 0.0 {
                            generation_sample = Some((tokens, ms));
                        }
                    }
                    tokens_per_second =
                        valid_timing(t.get("predicted_per_second")).or(tokens_per_second);
                    prefill_ms = valid_timing(t.get("prompt_ms")).or(prefill_ms);
                    generation_ms = valid_timing(t.get("predicted_ms")).or(generation_ms);
                }
                if let Some(usage) = parsed.get("usage") {
                    prompt_tokens = usage
                        .get("prompt_tokens")
                        .and_then(Value::as_u64)
                        .or(prompt_tokens);
                    completion_tokens = usage
                        .get("completion_tokens")
                        .and_then(Value::as_u64)
                        .or(completion_tokens);
                }
                let Some(choice0) = parsed.get("choices").and_then(|c| c.get(0)) else {
                    continue;
                };
                if let Some(fr) = choice0.get("finish_reason").and_then(|v| v.as_str()) {
                    if !fr.is_empty() {
                        if finish_reason.is_none() {
                            watchdog.progress(tokio::time::Instant::now());
                        }
                        finish_reason = Some(fr.to_string());
                    }
                }
                let Some(delta) = choice0.get("delta") else {
                    continue;
                };

                if let Some(thinking) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .or_else(|| delta.get("thinking"))
                    .and_then(|v| v.as_str())
                {
                    if !thinking.is_empty() {
                        count_generated_bytes(&mut generated_bytes, thinking.len())?;
                        watchdog.progress(tokio::time::Instant::now());
                        on_token(true, thinking);
                    }
                }

                if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        count_generated_bytes(&mut generated_bytes, text.len())?;
                        watchdog.progress(tokio::time::Instant::now());
                        full_content.push_str(text);
                        on_token(false, text);
                    }
                }

                if let Some(tcs) = delta.get("tool_calls").filter(|v| !v.is_null()) {
                    let tcs = tcs
                        .as_array()
                        .ok_or("Invalid llama-server tool_calls array")?;
                    for tc in tcs {
                        if tc
                            .get("type")
                            .filter(|v| !v.is_null())
                            .is_some_and(|v| v.as_str() != Some("function"))
                        {
                            return Err("Unsupported llama-server tool call type".into());
                        }
                        let idx = tc
                            .get("index")
                            .and_then(Value::as_u64)
                            .ok_or("Missing or invalid tool call index")?;
                        if idx >= MAX_TOOL_CALLS as u64 {
                            return Err("llama-server tool call index exceeds limit".into());
                        }
                        let idx = idx as usize;
                        let entry = tool_acc.entry(idx).or_default();
                        if let Some(id) = tc.get("id").filter(|v| !v.is_null()) {
                            let id = id.as_str().ok_or("Invalid llama-server tool call ID")?;
                            if !id.is_empty() {
                                count_generated_bytes(&mut generated_bytes, id.len())?;
                                if entry.id.as_deref().is_some_and(|previous| previous != id) {
                                    return Err("Conflicting llama-server tool call IDs".into());
                                }
                                entry.id = Some(id.to_owned());
                            }
                        }
                        if let Some(func) = tc.get("function").filter(|v| !v.is_null()) {
                            if !func.is_object() {
                                return Err("Invalid llama-server tool function".into());
                            }
                            if let Some(name) = func.get("name").filter(|v| !v.is_null()) {
                                let name = name.as_str().ok_or("Invalid llama-server tool name")?;
                                count_generated_bytes(&mut generated_bytes, name.len())?;
                                if !name.is_empty() {
                                    watchdog.progress(tokio::time::Instant::now());
                                }
                                if entry.name.is_empty() && !name.is_empty() {
                                    on_token(
                                        true,
                                        &format!(
                                            "\n[Preparando llamada a herramienta: {name}...]\n"
                                        ),
                                    );
                                }
                                entry.name.push_str(name);
                            }
                            if let Some(args) = func.get("arguments").filter(|v| !v.is_null()) {
                                let args = args
                                    .as_str()
                                    .ok_or("Invalid llama-server tool argument fragment")?;
                                count_generated_bytes(&mut generated_bytes, args.len())?;
                                if !args.is_empty() {
                                    watchdog.progress(tokio::time::Instant::now());
                                }
                                entry.arguments.push_str(args);
                            }
                        }
                    }
                }
            }
        }

        // A clean EOF without a completion marker is not a successful
        // generation. Do not return partial tool calls to the executor.
        if !received_done && (finish_reason.is_none() || !line_buf.is_empty()) {
            return Err("llama-server stream ended before completion".into());
        }
        let tool_calls =
            finalize_tool_calls(tool_acc, finish_reason.as_deref(), body.get("tools"))?;
        super::validate_response_tools(
            &tool_calls,
            body.get("tools")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )?;

        if let Some(identity) = runtime_identity {
            if let Some(runtime) = self
                .active
                .lock()
                .await
                .as_mut()
                .filter(|runtime| Arc::ptr_eq(&runtime.identity, &identity))
            {
                if let Some(sample) = last_speculative.as_ref() {
                    runtime.memory_history.speculative_totals.observe(sample);
                }
                if let Some((tokens, ms)) = generation_sample {
                    runtime.memory_history.generation_totals.observe(tokens, ms);
                }
                if let Some((tokens, ms)) = prefill_sample {
                    runtime.memory_history.prefill_totals.observe(tokens, ms);
                }
                if runtime.mtp_enabled {
                    if let Some((tokens, ms, sample)) = mtp_sample {
                        runtime
                            .memory_history
                            .mtp_observations
                            .observe(tokens, ms, &sample);
                    }
                }
                runtime.memory_history.last_speculative = last_speculative;
            }
        }
        let recorded_prompt = prompt_tokens
            .or_else(|| prefill_sample.map(|(tokens, _)| tokens))
            .unwrap_or(0);
        let recorded_completion = completion_tokens
            .or_else(|| generation_sample.map(|(tokens, _)| tokens))
            .unwrap_or_else(|| (generated_bytes as u64).div_ceil(4));
        super::record_inference_usage("local", recorded_prompt, recorded_completion);
        Ok(ChatResponse {
            tokens_per_second,
            prefill_ms,
            generation_ms,
            prompt_tokens,
            content: full_content,
            tool_calls,
            finish_reason,
        })
    }
}

// Ignore invalid runtime measurements instead of replacing a valid sample.
fn valid_timing(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
}

#[cfg(test)]
#[test]
fn paired_mtp_observations_require_complete_consistent_timings() {
    let valid =
        json!({"predicted_n": 80, "predicted_ms": 1000, "draft_n": 100, "draft_n_accepted": 60});
    let (tokens, ms, sample) = mtp_timing_sample(&valid).unwrap();
    let mut totals = MtpObservations::default();
    totals.observe(tokens, ms, &sample);
    totals.observe(0, 1000.0, &sample);
    totals.observe(80, 0.0, &sample);
    totals.observe(
        80,
        1000.0,
        &SpeculativeSample {
            drafted: 0,
            accepted: 0,
        },
    );
    assert_eq!(
        (
            totals.generation.measured_generations,
            totals.speculation.measured_generations
        ),
        (1, 1)
    );
    assert_eq!(
        (
            totals.generation.tokens,
            totals.speculation.drafted,
            totals.speculation.accepted
        ),
        (80, 100, 60)
    );
    assert!(mtp_timing_sample(&json!({"predicted_n": 80, "predicted_ms": 1000})).is_none());
    assert!(mtp_timing_sample(
        &json!({"predicted_n": 80, "predicted_ms": 1000, "draft_n": 100, "draft_n_accepted": 90})
    )
    .is_none());
    assert!(
        mtp_timing_sample(&json!({"predicted_n": 80, "draft_n": 100, "draft_n_accepted": 60}))
            .is_none()
    );
}

#[cfg(test)]
#[test]
fn generation_totals_use_token_counts_and_elapsed_time() {
    let mut totals = GenerationTotals::default();
    totals.observe(10, 1000.0);
    totals.observe(90, 3000.0);
    totals.observe(20, 0.0);
    totals.observe(20, f64::NAN);
    totals.observe(u64::MAX, 1.0);
    assert_eq!(
        (
            totals.measured_generations,
            totals.tokens,
            totals.milliseconds
        ),
        (2, 100, 4000.0)
    );
}

#[cfg(test)]
#[test]
fn speculative_totals_accumulate_counts_without_partial_overflow() {
    let mut totals = SpeculativeTotals::default();
    totals.observe(&SpeculativeSample {
        drafted: 10,
        accepted: 9,
    });
    totals.observe(&SpeculativeSample {
        drafted: 90,
        accepted: 45,
    });
    assert_eq!(
        (totals.measured_generations, totals.drafted, totals.accepted),
        (2, 100, 54)
    );
    totals.observe(&SpeculativeSample {
        drafted: u64::MAX,
        accepted: 0,
    });
    assert_eq!(
        (totals.measured_generations, totals.drafted, totals.accepted),
        (2, 100, 54)
    );
}

#[cfg(test)]
#[test]
fn speculative_sample_requires_consistent_explicit_counts() {
    assert!(speculative_sample(&json!({"draft_n": 8, "draft_n_accepted": 9})).is_none());
    assert!(speculative_sample(&json!({"draft_n": 8})).is_none());
    assert!(speculative_sample(&json!({"draft_n": -1, "draft_n_accepted": 0})).is_none());
    let sample = speculative_sample(&json!({"draft_n": 8, "draft_n_accepted": 0})).unwrap();
    assert_eq!((sample.drafted, sample.accepted), (8, 0));
}

#[cfg(test)]
#[test]
fn runtime_timing_rejects_invalid_values() {
    assert_eq!(valid_timing(Some(&serde_json::json!(12.5))), Some(12.5));
    assert_eq!(valid_timing(Some(&serde_json::json!(0))), Some(0.0));
    assert_eq!(valid_timing(Some(&serde_json::json!(-1))), None);
    assert_eq!(valid_timing(Some(&serde_json::json!("12.5"))), None);
    assert_eq!(valid_timing(Some(&Value::Null)), None);
    assert_eq!(valid_timing(None), None);
}

// Tokenizer endpoints are auxiliary, not a reason to accept unbounded
// response bodies. An unavailable estimate falls back to an exclusive lease.
const MAX_TOKENIZER_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROMPT_COUNTS: usize = 16;

// Both preflight and generation use precisely these template inputs. Sampling
// parameters and output limits do not participate in the rendered prompt.
fn prompt_template_inputs(body: &Value) -> BTreeMap<&str, &Value> {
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
fn prompt_count_key(inputs: &BTreeMap<&str, &Value>) -> Option<[u8; 32]> {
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
struct PromptCountCache {
    entries: VecDeque<([u8; 32], u32)>,
}
impl PromptCountCache {
    fn get(&self, key: &[u8; 32]) -> Option<u32> {
        self.entries
            .iter()
            .find(|(digest, _)| digest == key)
            .map(|(_, tokens)| *tokens)
    }
    fn insert(&mut self, key: [u8; 32], tokens: u32) {
        self.entries.retain(|(digest, _)| digest != &key);
        if self.entries.len() >= MAX_PROMPT_COUNTS {
            self.entries.pop_front();
        }
        self.entries.push_back((key, tokens));
    }
}

fn runtime_reported_model_id<'a>(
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
fn runtime_model_matches(models: &Value, expected: &str, unique_alias: bool) -> bool {
    runtime_reported_model_id(models, expected, unique_alias).is_some()
}

#[cfg(test)]
#[test]
fn local_authentication_is_per_runtime_and_not_in_url() {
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
fn runtime_identity_requires_exact_alias_or_legacy_model_name() {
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

async fn bounded_tokenizer_json(response: reqwest::Response) -> Option<Value> {
    let response = response.error_for_status().ok()?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_TOKENIZER_JSON_BYTES as u64)
    {
        return None;
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if chunk.len() > MAX_TOKENIZER_JSON_BYTES.saturating_sub(bytes.len()) {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

fn required_context_permits(
    capacity: u32,
    prompt: Option<u32>,
    output: Option<u32>,
) -> Result<u32, String> {
    if capacity == 0 {
        return Err("The shared context has no capacity".into());
    }
    if let Some(prompt) = prompt {
        if prompt >= capacity {
            return Err(format!("The prompt requires {prompt} tokens, leaving no generation space in the {capacity}-token shared context. Shorten or compact the prompt, or increase the model context."));
        }
    }
    // max_tokens is an upper bound, not a promise that generation will reach
    // that length. Reserve the entire window for requests that may fill it,
    // preserving existing output settings rather than silently rewriting them.
    Ok(match (prompt, output) {
        (Some(prompt), Some(output)) => prompt.saturating_add(output).min(capacity).max(1),
        _ => capacity,
    })
}

/// llama-server refuses an effort level the model's chat template does not define.
fn rejects_reasoning_effort(status: u16, error: &str, body: &Value) -> bool {
    status == 400
        && body.get("reasoning_effort").is_some()
        && error.contains("reasoning_effort")
        && error.contains("not supported by the chat template")
}

fn apply_reasoning_options(body: &mut Value, effort: Option<&str>) {
    // Levels some chat templates define beyond low/medium/high are sent as the template spells them.
    if let Some(level) = effort
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "minimal" | "xhigh" | "max"))
    {
        body["chat_template_kwargs"] = json!({ "enable_thinking": true });
        body["reasoning_budget"] = json!(if level == "minimal" { 1024 } else { -1 });
        body["reasoning_effort"] = json!(level);
        return;
    }
    if let Some(effort) = super::normalize_reasoning_effort(effort) {
        match effort {
            "off" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": false });
                body["reasoning_effort"] = json!("none");
                body["reasoning_budget"] = json!(0);
            }
            "low" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("low");
                body["reasoning_budget"] = json!(1024);
            }
            "medium" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("medium");
                body["reasoning_budget"] = json!(4096);
            }
            "high" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("high");
                body["reasoning_budget"] = json!(-1);
            }
            _ => {}
        }
    }
}

/// Whether a runtime started with `current` slots can serve a lease asking for
/// `requested`. A plain request (`None`, used by workflows, swarm and headless)
/// only needs the full context window for each sequence, so it can reuse an
/// agent runtime with one slot, or with automatic slots, where shared-context
/// admission still applies. Fixed multi-slot runtimes split the window, so
/// they are not reused.
fn slots_compatible(current: Option<u32>, shared_context: bool, requested: Option<u32>) -> bool {
    current == requested
        || (requested.is_none()
            && match current {
                Some(0) | Some(1) => true,
                Some(_) => shared_context,
                None => false,
            })
}

async fn reserve_shared_context(
    budget: Arc<Semaphore>,
    capacity: u32,
    prompt_tokens: Option<u32>,
    output_tokens: Option<u32>,
) -> Result<OwnedSemaphorePermit, String> {
    let required = required_context_permits(capacity, prompt_tokens, output_tokens)?;
    budget
        .acquire_many_owned(required)
        .await
        .map_err(|err| err.to_string())
}

#[derive(Clone, Default)]
struct RuntimeCapabilities {
    unified_context: bool,
    auto_gpu_layers: bool,
    fit: bool,
    mtp: bool,
    cpu_moe: bool,
    n_cpu_moe: bool,
    model_alias: bool,
    api_key_file: bool,
}

// Keep eligibility independent of process startup so incompatible combinations
// can be tested without a llama-server executable.
#[derive(Default)]
struct LoadOutcome {
    gpu_oom: bool,
    mtp_attempted: bool,
    moe_unsupported: bool,
}

struct LoadAttempt<'a> {
    allow_mtp: bool,
    moe: MoeOffload,
    recovery_storage: Option<&'a Option<std::collections::HashMap<u64, u64>>>,
    preventive: Option<(&'a mut Option<u64>, &'a mut Option<MoeOffload>)>,
}

impl<'a> LoadAttempt<'a> {
    fn new(allow_mtp: bool, moe: MoeOffload) -> Self {
        Self {
            allow_mtp,
            moe,
            recovery_storage: None,
            preventive: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoeOffload {
    None,
    Full,
    Layers(u64),
}

impl MoeOffload {
    fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Full => "full",
            Self::Layers(_) => "dynamic_partial",
        }
    }
}

// Host headroom is a safety gate, not an estimate of expert tensor size.
fn budgeted_moe_recovery_modes(
    _shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
) -> Vec<MoeOffload> {
    if available_ram.is_none_or(|mb| mb < 2048) {
        return vec![];
    }
    match budgeted {
        Some(0) => vec![],
        Some(n @ 1..=4096) => {
            let small = (n / 2).max(1);
            if small == n {
                vec![MoeOffload::Layers(n)]
            } else {
                vec![MoeOffload::Layers(small), MoeOffload::Layers(n)]
            }
        }
        Some(_) => vec![],
        // Unknown tensor sizes or host headroom cannot justify an automatic offload.
        None => vec![],
    }
}

// Never replace native fitting when it is supported.
fn preventive_expert_mode(
    caps: &RuntimeCapabilities,
    suggested: Option<u64>,
) -> Option<MoeOffload> {
    if caps.fit || !caps.n_cpu_moe {
        return None;
    }
    suggested
        .filter(|n| (1..=4096).contains(n))
        .map(MoeOffload::Layers)
}

#[cfg(test)]
#[test]
fn preventive_expert_placement_only_on_legacy_runtime() {
    let legacy = parse_runtime_capabilities("--n-cpu-moe N");
    let native = parse_runtime_capabilities("--n-cpu-moe N\n--fit [on|off]");
    assert!(preventive_expert_mode(&legacy, Some(4)) == Some(MoeOffload::Layers(4)));
    assert!(preventive_expert_mode(&native, Some(4)).is_none());
    assert!(preventive_expert_mode(&RuntimeCapabilities::default(), Some(4)).is_none());
    assert!(preventive_expert_mode(&legacy, None).is_none());
    assert!(preventive_expert_mode(&legacy, Some(0)).is_none());
    assert!(preventive_expert_mode(&legacy, Some(4097)).is_none());
}

// Revalidate the cold-load candidate against fresh host headroom. Keep the
// native fitting attempt first and at most two increasing recovery placements.
fn prioritized_moe_recovery_modes(
    shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
    suggested: Option<u64>,
) -> Vec<MoeOffload> {
    if !shared && available_ram.is_some_and(|mb| mb >= 2048) {
        if let (Some(n @ 1..=4096), Some(candidate)) = (budgeted, suggested) {
            if candidate > 0 && candidate <= n {
                return if candidate == n {
                    vec![MoeOffload::Layers(n)]
                } else {
                    vec![MoeOffload::Layers(candidate), MoeOffload::Layers(n)]
                };
            }
        }
    }
    budgeted_moe_recovery_modes(shared, available_ram, budgeted)
}

#[cfg(test)]
#[test]
fn prioritized_moe_recovery_requires_fresh_budget() {
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(8), Some(6))
            == vec![MoeOffload::Layers(6), MoeOffload::Layers(8)]
    );
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(8), Some(8))
            == vec![MoeOffload::Layers(8)]
    );
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(4), Some(6))
            == vec![MoeOffload::Layers(2), MoeOffload::Layers(4)]
    );
    assert!(prioritized_moe_recovery_modes(false, Some(8192), Some(0), Some(6)).is_empty());
    assert!(
        prioritized_moe_recovery_modes(true, Some(8192), Some(8), Some(6))
            == vec![MoeOffload::Layers(4), MoeOffload::Layers(8)]
    );
    assert!(prioritized_moe_recovery_modes(false, Some(8192), None, Some(6)).is_empty());
    assert!(prioritized_moe_recovery_modes(false, None, Some(8), Some(6)).is_empty());
}

#[cfg(test)]
#[test]
fn budgeted_moe_recovery_is_bounded_and_preserves_fallback() {
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(0)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(1)) == vec![MoeOffload::Layers(1)]);
    assert!(
        budgeted_moe_recovery_modes(true, Some(8192), Some(7))
            == vec![MoeOffload::Layers(3), MoeOffload::Layers(7)]
    );
    assert!(
        budgeted_moe_recovery_modes(false, Some(8192), Some(4096))
            == vec![MoeOffload::Layers(2048), MoeOffload::Layers(4096)]
    );
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(4097)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(8192), None).is_empty());
    assert!(budgeted_moe_recovery_modes(true, None, None).is_empty());
    assert!(budgeted_moe_recovery_modes(true, None, Some(7)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(1024), Some(7)).is_empty());
}

// Full-only runtimes may offload all experts only with complete verified
// coverage and a fresh host budget sufficient for every routed layer.
fn compatible_moe_recovery_modes(
    caps: &RuntimeCapabilities,
    shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
    total_layers: Option<u64>,
    suggested: Option<u64>,
) -> Vec<MoeOffload> {
    if caps.n_cpu_moe {
        return prioritized_moe_recovery_modes(shared, available_ram, budgeted, suggested);
    }
    if caps.cpu_moe
        && available_ram.is_some_and(|mb| mb >= 2048)
        && total_layers.is_some_and(|n| (1..=4096).contains(&n) && budgeted == Some(n))
    {
        return vec![MoeOffload::Full];
    }
    vec![]
}

#[cfg(test)]
#[test]
fn full_only_moe_requires_verified_complete_host_budget() {
    let caps = parse_runtime_capabilities("--cpu-moe");
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), Some(4), Some(4), None)
            == vec![MoeOffload::Full]
    );
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), Some(3), Some(4), None).is_empty()
    );
    assert!(compatible_moe_recovery_modes(&caps, false, None, Some(4), Some(4), None).is_empty());
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), None, Some(4), None).is_empty()
    );
    assert!(compatible_moe_recovery_modes(
        &RuntimeCapabilities::default(),
        false,
        Some(8192),
        Some(4),
        Some(4),
        None
    )
    .is_empty());
}

fn moe_offload_args(
    mode: MoeOffload,
    caps: &RuntimeCapabilities,
    metadata: &super::gguf_metadata::GgufMetadata,
) -> Option<Vec<String>> {
    let (total, used) = metadata.expert_count.zip(metadata.expert_used_count)?;
    if used == 0 || used > total {
        return None;
    }
    match mode {
        MoeOffload::Layers(n)
            if caps.n_cpu_moe
                && n > 0
                && metadata.block_count.is_some_and(|b| n <= b && b <= 4096) =>
        {
            Some(vec!["--n-cpu-moe".into(), n.to_string()])
        }
        MoeOffload::Full if caps.cpu_moe => Some(vec!["--cpu-moe".into()]),
        _ => None,
    }
}

fn mtp_eligible(
    caps: &RuntimeCapabilities,
    metadata: &super::gguf_metadata::GgufMetadata,
    slots: Option<u32>,
    multimodal: bool,
) -> bool {
    caps.mtp
        && !multimodal
        && slots.is_none_or(|n| n == 1)
        && matches!(metadata.architecture.as_str(), "qwen35" | "qwen35moe")
        && metadata.nextn_predict_layers.is_some_and(|n| n > 0)
}

fn parse_runtime_capabilities(help: &str) -> RuntimeCapabilities {
    let mut caps = RuntimeCapabilities::default();
    let mut gpu_option = false;
    let mut spec_option = false;
    let (mut mentions_auto, mut mentions_all) = (false, false);
    for line in help.lines() {
        let line = line.trim_start();
        if line.starts_with('-') {
            let has_flag = |flag: &str| {
                line.split_whitespace()
                    .take_while(|word| word.starts_with('-'))
                    .any(|word| word.trim_end_matches(',') == flag)
            };
            caps.unified_context |= has_flag("--kv-unified");
            caps.fit |= has_flag("--fit");
            caps.cpu_moe |= has_flag("--cpu-moe");
            caps.n_cpu_moe |= has_flag("--n-cpu-moe");
            caps.model_alias |= has_flag("--alias");
            caps.api_key_file |= has_flag("--api-key-file");
            spec_option = has_flag("--spec-type");
            gpu_option = has_flag("--n-gpu-layers") || has_flag("--gpu-layers") || has_flag("-ngl");
            mentions_auto = false;
            mentions_all = false;
        }
        if spec_option {
            // Require the explicit MTP mode, not a generic mention of speculation.
            caps.mtp |= line
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| word == "draft-mtp");
        }
        if gpu_option {
            for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                mentions_auto |= word == "auto";
                mentions_all |= word == "all";
            }
            caps.auto_gpu_layers |= mentions_auto && mentions_all;
        }
    }
    caps
}

// Automatic GPU mode may recover from a failed default-sized compute
// buffer allocation. Never change context, quantization, GPU layers, or a
// non-default batch setting; never persist the reduced microbatch.
// Use a single memory pool; never sum host RAM and shared GPU memory.
// DXGI is a per-process budget, not global free VRAM; use it for an
// advisory signal only. Never drive explicit expert placement from DXGI.
fn initial_hardware_budget(h: &crate::hardware::HardwareProfile) -> Option<(u64, bool)> {
    if h.gpus.len() != 1 {
        return None;
    }
    if h.shared_memory_likely {
        let host = h.available_ram_mb?;
        let budget = if h.os == "macos" {
            h.metal_recommended_working_set_mb
                .map_or(host, |limit| host.min(limit))
        } else {
            host
        };
        return Some((budget, false));
    }
    if let Some(free) =
        initial_available_memory_mb(false, 1, h.available_ram_mb, h.largest_free_vram_mb)
    {
        return Some((free, true));
    }
    if h.os == "windows" && h.dxgi_memory_budgets.len() == 1 {
        let dxgi = &h.dxgi_memory_budgets[0];
        let headroom = dxgi.local_budget_mb?.saturating_sub(dxgi.local_usage_mb?);
        return Some((headroom, false));
    }
    None
}

fn initial_available_memory_mb(
    shared: bool,
    gpu_count: usize,
    host_mb: Option<u64>,
    gpu_mb: Option<u64>,
) -> Option<u64> {
    if gpu_count != 1 {
        return None;
    }

    if shared {
        host_mb
    } else {
        gpu_mb
    }
}

#[cfg(test)]
#[test]
fn initial_memory_pool_does_not_double_count_shared_memory() {
    assert_eq!(
        initial_available_memory_mb(true, 1, Some(32768), Some(16384)),
        Some(32768)
    );
    assert_eq!(
        initial_available_memory_mb(false, 1, Some(32768), Some(8192)),
        Some(8192)
    );
    assert_eq!(
        initial_available_memory_mb(false, 2, Some(32768), Some(8192)),
        None
    );
    assert_eq!(initial_available_memory_mb(true, 1, None, Some(8192)), None);
    assert_eq!(
        initial_available_memory_mb(false, 1, Some(32768), Some(0)),
        Some(0)
    );
}

// Conservative storage-pressure signal, not a resident-memory estimate.
fn initial_storage_shortfall(model_bytes: u64, available_mb: u64) -> Option<u64> {
    if model_bytes == 0 {
        return None;
    }
    let available = available_mb.checked_mul(1024 * 1024)?;
    // Reserve at least 1 GiB and 15% for runtime allocations.
    let reserve = (available / 100 * 15).max(1024 * 1024 * 1024);
    Some(model_bytes.saturating_sub(available.saturating_sub(reserve)))
}

fn initial_storage_pressure(model_bytes: u64, available_mb: u64) -> Option<bool> {
    initial_storage_shortfall(model_bytes, available_mb).map(|bytes| bytes > 0)
}

// Advisory only: disk tensor bytes do not guarantee an equivalent VRAM saving.
fn suggested_expert_prefix(
    layers: &std::collections::HashMap<u64, u64>,
    shortfall: u64,
    host_mb: u64,
) -> Option<u64> {
    if shortfall == 0 {
        return None;
    }
    let fit = super::gguf_metadata::routed_layers_within_host_budget(layers, host_mb, false)?;
    let mut total = 0u64;
    for layer in 0..fit {
        total = total.checked_add(*layers.get(&layer)?)?;
        if total >= shortfall {
            return Some(layer + 1);
        }
    }
    None
}

#[cfg(test)]
#[test]
fn preventive_expert_prefix_requires_enough_host_budget_and_storage() {
    use std::collections::HashMap;
    let gib = 1024u64 * 1024 * 1024;
    let layers = HashMap::from([(0, gib), (1, gib), (2, gib), (3, gib)]);
    assert_eq!(suggested_expert_prefix(&layers, gib, 8192), Some(1));
    assert_eq!(suggested_expert_prefix(&layers, gib + 1, 8192), Some(2));
    assert_eq!(suggested_expert_prefix(&layers, 4 * gib, 8192), None);
    assert_eq!(suggested_expert_prefix(&layers, gib, 2048), None);
    assert_eq!(suggested_expert_prefix(&layers, 0, 8192), None);
    assert_eq!(
        suggested_expert_prefix(&HashMap::from([(1, gib)]), gib, 8192),
        None
    );
}

#[cfg(test)]
#[test]
fn initial_storage_pressure_reserves_runtime_headroom() {
    let gib = 1024u64 * 1024 * 1024;
    assert_eq!(initial_storage_pressure(6 * gib, 8192), Some(false));
    assert_eq!(initial_storage_pressure(7 * gib, 8192), Some(true));
    assert_eq!(initial_storage_pressure(gib, 0), Some(true));
    assert_eq!(initial_storage_pressure(0, 8192), None);
    assert_eq!(initial_storage_pressure(gib, u64::MAX), None);
}

fn memory_retry_config(
    config: &ModelLoadConfig,
    explicit_gpu_oom: bool,
) -> Option<ModelLoadConfig> {
    if !explicit_gpu_oom
        || config.gpu_layers != super::GPU_LAYERS_AUTO
        || config.batch_size != 2048
        || config.ubatch_size != 512
    {
        return None;
    }
    let mut retry = config.clone();
    retry.ubatch_size = 128;
    Some(retry)
}

// Explicit expert placement must not be silently changed by automatic fitting.
fn gpu_args_for_placement(
    layers: i32,
    caps: &RuntimeCapabilities,
    mode: MoeOffload,
) -> Result<Vec<String>, String> {
    if layers == super::GPU_LAYERS_AUTO && mode != MoeOffload::None {
        return gpu_layer_args(-1, caps);
    }
    gpu_layer_args(layers, caps)
}

fn gpu_layer_args(layers: i32, caps: &RuntimeCapabilities) -> Result<Vec<String>, String> {
    let value = match layers {
        super::GPU_LAYERS_AUTO if caps.auto_gpu_layers && caps.fit => "auto".to_owned(),
        super::GPU_LAYERS_AUTO => "-1".to_owned(),
        -1 if caps.auto_gpu_layers => "all".to_owned(),
        -1 => "-1".to_owned(),
        n if n >= 0 => n.to_string(),
        _ => return Err("Invalid GPU layer setting".into()),
    };
    let mut args = vec!["--n-gpu-layers".to_owned(), value];
    if caps.fit {
        // Upstream defaults to fitting unset parameters. In explicit GPU
        // modes, do not allow that mechanism to change the requested setup.
        let fit = if layers == super::GPU_LAYERS_AUTO {
            "on"
        } else {
            "off"
        };
        args.extend(["--fit".to_owned(), fit.to_owned()]);
    }
    Ok(args)
}

async fn runtime_capabilities(binary: &str) -> RuntimeCapabilities {
    type Entry = (
        std::path::PathBuf,
        super::ArchitectureFingerprint,
        std::time::Instant,
        RuntimeCapabilities,
    );
    static CACHE: OnceLock<std::sync::Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(VecDeque::new()));
    let canonical = std::fs::canonicalize(binary).ok();
    let before = canonical
        .as_deref()
        .and_then(super::architecture_fingerprint);
    if let (Some(path), Some(fingerprint)) = (&canonical, &before) {
        if let Ok(entries) = cache.lock() {
            if let Some((_, _, _, caps)) = entries.iter().find(|(p, f, t, _)| {
                p == path && f == fingerprint && t.elapsed() < Duration::from_secs(60)
            }) {
                return caps.clone();
            }
        }
    }
    let Some(caps) = probe_runtime_capabilities(binary).await else {
        return RuntimeCapabilities::default();
    };
    if let (Some(path), Some(fingerprint)) = (canonical, before) {
        if std::fs::canonicalize(binary).ok().as_ref() == Some(&path)
            && super::architecture_fingerprint(&path).as_ref() == Some(&fingerprint)
        {
            if let Ok(mut entries) = cache.lock() {
                entries.retain(|(p, _, t, _)| p != &path && t.elapsed() < Duration::from_secs(60));
                if entries.len() >= 16 {
                    entries.pop_front();
                }
                entries.push_back((path, fingerprint, std::time::Instant::now(), caps.clone()));
            }
        }
    }
    caps
}

async fn probe_runtime_capabilities(binary: &str) -> Option<RuntimeCapabilities> {
    let mut command = Command::new(binary);
    #[cfg(target_os = "windows")]
    command.creation_flags(0x0800_0000);
    use tokio::io::AsyncReadExt;
    const MAX_HELP_BYTES: u64 = 512 * 1024;
    command
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(mut child) = command.spawn() else {
        return None;
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return None;
    };
    let mut stdout = stdout.take(MAX_HELP_BYTES + 1);
    let mut stderr = stderr.take(MAX_HELP_BYTES + 1);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
            child.wait()
        )
    })
    .await;
    let Ok(Ok((_, _, status))) = result else {
        return None;
    };
    if !status.success() || out.len() as u64 > MAX_HELP_BYTES || err.len() as u64 > MAX_HELP_BYTES {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out);
    let stderr = String::from_utf8_lossy(&err);
    Some(parse_runtime_capabilities(&format!("{stdout}\n{stderr}")))
}

fn check_load_cancel(cancel: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        Err("__CANCELLED__".into())
    } else {
        Ok(())
    }
}

// Use only for read-only/cancellation-safe futures, not child termination or
// the complete runtime replacement transaction.
async fn wait_or_cancel<T>(
    future: impl std::future::Future<Output = T>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, String> {
    if let Some(flag) = cancel {
        tokio::select! {
            biased;
            _ = wait_until_cancelled(flag) => Err("__CANCELLED__".into()),
            value = future => Ok(value),
        }
    } else {
        Ok(future.await)
    }
}

async fn wait_until_cancelled(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    loop {
        if flag.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

fn pick_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("No se pudo asignar puerto local libre: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("No se pudo leer puerto local: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_retry_only_reduces_default_microbatch_in_auto_gpu_mode() {
        let (config, _) = crate::inference::resolve_load_config_from_profile(
            "unused".into(),
            "test.gguf",
            crate::inference::ModelTuningProfile::default(),
            Some(8192),
            None,
        );
        assert!(memory_retry_config(&config, false).is_none());
        let retry = memory_retry_config(&config, true).unwrap();
        assert_eq!(retry.ubatch_size, 128);
        let mut expected = config.clone();
        expected.ubatch_size = 128;
        assert!(retry == expected);
        assert!(memory_retry_config(&retry, true).is_none());
        let mut manual = config;
        manual.gpu_layers = -1;
        assert!(memory_retry_config(&manual, true).is_none());
        manual.gpu_layers = super::super::GPU_LAYERS_AUTO;
        manual.ubatch_size = 256;
        assert!(memory_retry_config(&manual, true).is_none());
    }

    #[test]
    fn gpu_layer_modes_preserve_explicit_settings_and_legacy_compatibility() {
        let caps = parse_runtime_capabilities("-ngl, --n-gpu-layers N  exact number, 'auto', or 'all'\n-fit, --fit [on|off]\n--kv-unified");
        assert_eq!(
            gpu_args_for_placement(-2, &caps, MoeOffload::None).unwrap(),
            vec!["--n-gpu-layers", "auto", "--fit", "on"]
        );
        assert_eq!(
            gpu_args_for_placement(-2, &caps, MoeOffload::Layers(4)).unwrap(),
            vec!["--n-gpu-layers", "all", "--fit", "off"]
        );
        assert!(caps.unified_context);
        assert_eq!(
            gpu_layer_args(-2, &caps).unwrap(),
            vec!["--n-gpu-layers", "auto", "--fit", "on"]
        );
        assert_eq!(
            gpu_layer_args(-1, &caps).unwrap(),
            vec!["--n-gpu-layers", "all", "--fit", "off"]
        );
        assert_eq!(
            gpu_layer_args(0, &caps).unwrap(),
            vec!["--n-gpu-layers", "0", "--fit", "off"]
        );
        assert_eq!(
            gpu_layer_args(24, &caps).unwrap(),
            vec!["--n-gpu-layers", "24", "--fit", "off"]
        );
        let legacy = parse_runtime_capabilities("--n-gpu-layers N\n--fit-ctx N");
        assert_eq!(
            gpu_layer_args(-2, &legacy).unwrap(),
            vec!["--n-gpu-layers", "-1"]
        );
        assert!(gpu_layer_args(-3, &caps).is_err());
    }

    #[test]
    fn runtime_capabilities_handle_wrapped_help_and_ignore_unrelated_options() {
        let wrapped = parse_runtime_capabilities(
            "-ngl, --gpu-layers, --n-gpu-layers N\n    maximum GPU layers: 'auto',\n    or 'all'\n-fit, --fit [on|off]\n--kv-unified");
        assert!(wrapped.auto_gpu_layers && wrapped.fit && wrapped.unified_context);
        let unrelated = parse_runtime_capabilities(
            "--n-gpu-layers N\n    maximum GPU layers\n--other auto all\n--fit-ctx N",
        );
        assert!(!unrelated.auto_gpu_layers && !unrelated.fit);
        let alias = parse_runtime_capabilities("--gpu-layers N  auto or all\n--fit [on|off]");
        assert!(alias.auto_gpu_layers && alias.fit);
        assert_eq!(
            gpu_layer_args(8, &unrelated).unwrap(),
            vec!["--n-gpu-layers", "8"]
        );
    }

    #[test]
    fn mtp_eligibility_rejects_unsupported_model_and_parallel_modes() {
        let caps = parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]");
        let mut model = super::super::gguf_metadata::GgufMetadata {
            architecture: "qwen35".into(),
            nextn_predict_layers: Some(1),
            ..Default::default()
        };
        assert!(mtp_eligible(&caps, &model, None, false));
        assert!(mtp_eligible(&caps, &model, Some(1), false));
        assert!(!mtp_eligible(&caps, &model, Some(0), false));
        assert!(!mtp_eligible(&caps, &model, Some(2), false));
        assert!(!mtp_eligible(&caps, &model, None, true));
        assert!(!mtp_eligible(
            &RuntimeCapabilities::default(),
            &model,
            None,
            false
        ));
        model.architecture = "qwen35moe".into();
        assert!(mtp_eligible(&caps, &model, None, false));
        model.nextn_predict_layers = None;
        assert!(!mtp_eligible(&caps, &model, None, false));
        model.nextn_predict_layers = Some(0);
        assert!(!mtp_eligible(&caps, &model, None, false));
        model.nextn_predict_layers = Some(1);
        model.architecture = "llama".into();
        assert!(!mtp_eligible(&caps, &model, None, false));
    }

    #[test]
    fn moe_offload_arguments_require_valid_metadata_and_runtime_support() {
        let caps = parse_runtime_capabilities("--cpu-moe\n--n-cpu-moe N");
        let mut model = super::super::gguf_metadata::GgufMetadata {
            architecture: "qwen35moe".into(),
            block_count: Some(48),
            expert_count: Some(256),
            expert_used_count: Some(8),
            ..Default::default()
        };
        assert_eq!(
            moe_offload_args(MoeOffload::Layers(6), &caps, &model),
            Some(vec!["--n-cpu-moe".into(), "6".into()])
        );
        assert_eq!(
            moe_offload_args(MoeOffload::Layers(12), &caps, &model),
            Some(vec!["--n-cpu-moe".into(), "12".into()])
        );
        assert_eq!(
            moe_offload_args(MoeOffload::Full, &caps, &model),
            Some(vec!["--cpu-moe".into()])
        );
        assert!(moe_offload_args(
            MoeOffload::Layers(12),
            &RuntimeCapabilities::default(),
            &model
        )
        .is_none());
        assert!(moe_offload_args(MoeOffload::None, &caps, &model).is_none());
        model.block_count = Some(4097);
        assert!(moe_offload_args(MoeOffload::Layers(12), &caps, &model).is_none());
        model.block_count = Some(2);
        assert_eq!(
            moe_offload_args(MoeOffload::Layers(1), &caps, &model),
            Some(vec!["--n-cpu-moe".into(), "1".into()])
        );
        model.expert_used_count = Some(257);
        assert!(moe_offload_args(MoeOffload::Full, &caps, &model).is_none());
        model.expert_used_count = None;
        assert!(moe_offload_args(MoeOffload::Layers(12), &caps, &model).is_none());
    }

    #[test]
    fn moe_capabilities_distinguish_full_and_partial_offload() {
        let caps = parse_runtime_capabilities("-cmoe, --cpu-moe\n-ncmoe, --n-cpu-moe N");
        assert!(caps.cpu_moe && caps.n_cpu_moe);
        let full = parse_runtime_capabilities("--cpu-moe");
        assert!(full.cpu_moe && !full.n_cpu_moe);
        let partial = parse_runtime_capabilities("--n-cpu-moe N");
        assert!(!partial.cpu_moe && partial.n_cpu_moe);
        let unrelated =
            parse_runtime_capabilities("--cpu-moe-other\n--other --n-cpu-moe-description");
        assert!(!unrelated.cpu_moe && !unrelated.n_cpu_moe);
        let legacy =
            parse_runtime_capabilities("--other N\n    mentions --cpu-moe and --n-cpu-moe");
        assert!(!legacy.cpu_moe && !legacy.n_cpu_moe);
    }

    #[test]
    fn mtp_capability_requires_explicit_spec_type_mode() {
        assert!(parse_runtime_capabilities("--spec-type TYPE [none,draft-mtp]").mtp);
        assert!(parse_runtime_capabilities("--spec-type TYPE\n    none, draft-mtp").mtp);
        assert!(
            !parse_runtime_capabilities("--spec-type TYPE [none,draft]\n--other draft-mtp").mtp
        );
        assert!(!parse_runtime_capabilities("--spec-type-other draft-mtp").mtp);
        assert!(!parse_runtime_capabilities("--spec-type TYPE [draft-mtp-other]").mtp);
        assert!(!parse_runtime_capabilities("").mtp);
    }

    #[test]
    fn generation_watchdog_requires_semantic_progress_before_deadline() {
        let start = tokio::time::Instant::now();
        let mut watchdog = GenerationWatchdog::new(start);
        assert!(watchdog.check(start + Duration::from_secs(299)).is_ok());
        assert!(watchdog.check(start + GENERATION_IDLE_TIMEOUT).is_err());
        watchdog.progress(start + Duration::from_secs(200));
        assert!(watchdog.check(start + Duration::from_secs(301)).is_ok());
        assert!(watchdog.check(start + Duration::from_secs(500)).is_err());
    }

    #[tokio::test]
    async fn generation_watchdog_interrupts_pending_reads_and_respects_cancel() {
        let watchdog = GenerationWatchdog {
            deadline: tokio::time::Instant::now() + Duration::from_millis(20),
        };
        assert!(watchdog
            .next(std::future::pending::<()>(), None)
            .await
            .is_err());
        let cancel = Arc::new(AtomicBool::new(true));
        assert_eq!(
            watchdog
                .next(std::future::ready(()), Some(&cancel))
                .await
                .unwrap_err(),
            "__CANCELLED__"
        );
    }

    #[tokio::test]
    async fn idle_watchdog_requires_consecutive_failures_and_resets_when_busy() {
        let mut watchdog = IdleRuntimeWatchdog::new();
        assert!(!watchdog.probe_due());
        assert!(!watchdog.record_probe(false));
        assert!(!watchdog.record_probe(false));
        watchdog.busy();
        assert!(!watchdog.probe_due());
        assert!(!watchdog.record_probe(false));
        assert!(!watchdog.record_probe(true));
        assert!(!watchdog.record_probe(false));
        assert!(!watchdog.record_probe(false));
        assert!(watchdog.record_probe(false));
    }

    #[test]
    fn startup_memory_diagnostics_survive_tail_eviction() {
        let mut diagnostics = StartupDiagnostics::default();
        diagnostics.record("ggml_cuda: CUDA error: out of memory".into());
        for _ in 0..MAX_STDERR_TAIL + 2 {
            diagnostics.record("other log".into());
        }
        assert!(diagnostics.gpu_memory_failure);
        assert!(diagnostics.retryable_gpu_oom());
        assert!(diagnostics.hint().contains("GPU memory"));
        assert!(!diagnostics.report().contains("ggml_cuda"));
        let mut host = StartupDiagnostics::default();
        host.record("VK_ERROR_OUT_OF_HOST_MEMORY".into());
        assert!(host.host_memory_failure);
        assert!(!host.gpu_memory_failure);
        assert!(!host.retryable_gpu_oom());
        diagnostics.record("VK_ERROR_OUT_OF_HOST_MEMORY".into());
        assert!(!diagnostics.retryable_gpu_oom());
        let mut unknown = StartupDiagnostics::default();
        unknown.record("failed to allocate buffer".into());
        assert!(unknown.allocation_failure);
        assert!(unknown.hint().contains("allocation failed"));
        let mut normal = StartupDiagnostics::default();
        normal.record("GPU buffer size = 100 MiB".into());
        assert!(normal.hint().is_empty());
    }

    #[test]
    fn tool_calls_require_offered_functions_complete_json_and_unique_ids() {
        let tools = json!([{"type":"function","function":{"name":"read_file"}}]);
        let make = |name: &str, args: &str, id: &str| ToolCallParts {
            id: Some(id.to_owned()),
            name: name.to_owned(),
            arguments: args.to_owned(),
        };
        let calls = finalize_tool_calls(
            BTreeMap::from([(0, make("read_file", r#"{"path":"test"}"#, "a"))]),
            Some("tool_calls"),
            Some(&tools),
        )
        .unwrap();
        assert_eq!(calls.len(), 1);
        for (name, args) in [
            ("read_file", "{"),
            ("read_file", "[]"),
            ("", "{}"),
            ("unknown", "{}"),
        ] {
            assert!(finalize_tool_calls(
                BTreeMap::from([(0, make(name, args, "a"))]),
                Some("tool_calls"),
                Some(&tools)
            )
            .is_err());
        }
        assert!(finalize_tool_calls(
            BTreeMap::from([
                (0, make("read_file", "{}", "a")),
                (1, make("read_file", "{}", "a"))
            ]),
            Some("tool_calls"),
            Some(&tools)
        )
        .is_err());
        assert!(finalize_tool_calls(
            BTreeMap::from([(1, make("read_file", "{}", "a"))]),
            Some("tool_calls"),
            Some(&tools)
        )
        .is_err());
        assert!(finalize_tool_calls(BTreeMap::new(), Some("tool_calls"), Some(&tools)).is_err());
        assert!(finalize_tool_calls(
            BTreeMap::from([(0, make("read_file", "{}", "a"))]),
            Some("stop"),
            Some(&tools)
        )
        .is_err());
        // Truncated by the token limit: partial calls are discarded, not an error.
        assert!(finalize_tool_calls(
            BTreeMap::from([(0, make("read_file", "{\"pa", "a"))]),
            Some("length"),
            Some(&tools)
        )
        .unwrap()
        .is_empty());
        assert!(finalize_tool_calls(
            BTreeMap::from([(0, make("read_file", "{}", "a"))]),
            Some("tool_calls"),
            None
        )
        .is_err());
    }

    #[test]
    fn unadvertised_tool_is_rejected_with_safe_recovery_identifier() {
        let tools = json!([{"type":"function","function":{"name":"read_file"}}]);
        let error = finalize_tool_calls(
            BTreeMap::from([(
                0,
                ToolCallParts {
                    id: Some("a".into()),
                    name: "mcp__news".into(),
                    arguments: "{}".into(),
                },
            )]),
            Some("tool_calls"),
            Some(&tools),
        )
        .unwrap_err();
        assert_eq!(rejected_tool_name(&error), Some(Some("mcp__news")));
        assert_eq!(
            rejected_tool_name(&unadvertised_tool_error("bad\nname")),
            Some(None)
        );
        assert_eq!(rejected_tool_name("other transport failure"), None);
    }

    #[test]
    fn sse_limits_reject_oversized_lines_and_aggregate_output() {
        let mut line = Vec::new();
        append_sse_piece(&mut line, &vec![b'x'; MAX_SSE_LINE_BYTES]).unwrap();
        assert!(append_sse_piece(&mut line, b"x").is_err());
        assert_eq!(line.len(), MAX_SSE_LINE_BYTES);
        let mut total = MAX_GENERATED_BYTES - 1;
        count_generated_bytes(&mut total, 1).unwrap();
        assert!(count_generated_bytes(&mut total, 1).is_err());
        assert_eq!(total, MAX_GENERATED_BYTES);
    }

    #[tokio::test]
    async fn local_http_client_does_not_follow_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await.unwrap();
            socket.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{addr}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        });
        let response = build_local_client()
            .unwrap()
            .post(format!("http://{addr}/v1/chat/completions"))
            .body("local-only")
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
        server.await.unwrap();
    }

    #[test]
    fn stderr_buffer_limits_unterminated_lines_and_retains_recent_errors() {
        let mut line = BoundedStderrLine::default();
        for _ in 0..(MAX_STDERR_LINE * 4) {
            assert!(line.push(b'x').is_none());
        }
        assert_eq!(line.bytes.len(), MAX_STDERR_LINE);
        let output = line.push(b'\n').unwrap();
        assert!(output.ends_with(" [truncated]"));
        assert!(line.bytes.is_empty());
        for byte in b"final error" {
            assert!(line.push(*byte).is_none());
        }
        assert_eq!(line.finish().as_deref(), Some("final error"));
        assert!(line.finish().is_none());
        let mut diagnostics = StartupDiagnostics::default();
        for i in 0..25 {
            diagnostics.record(i.to_string());
        }
        assert_eq!(diagnostics.tail.len(), MAX_STDERR_TAIL);
        assert_eq!(diagnostics.tail.first().map(String::as_str), Some("5"));
    }

    #[test]
    fn progress_gate_closes_even_on_drop() {
        let gate = LoadProgressGate::new();
        let observer = gate.0.clone();
        assert!(*observer.lock().unwrap());
        drop(gate);
        assert!(!*observer.lock().unwrap());
    }

    #[tokio::test]
    async fn cancellation_while_waiting_for_admission_does_not_acquire_lock() {
        let mutex = Mutex::new(());
        let held = mutex.lock().await;
        let flag = Arc::new(AtomicBool::new(true));
        assert!(wait_or_cancel(mutex.lock(), Some(&flag)).await.is_err());
        drop(held);
        assert!(mutex.try_lock().is_ok());
        assert!(wait_or_cancel(std::future::ready(7), Some(&flag))
            .await
            .is_err());
        flag.store(false, Ordering::SeqCst);
        assert_eq!(
            wait_or_cancel(std::future::ready(7), Some(&flag))
                .await
                .unwrap(),
            7
        );
    }

    #[test]
    fn extra_args_allow_only_validated_tuning() {
        assert_eq!(
            validated_extra_args("--rope-scaling=linear --rope-scale 2").unwrap(),
            vec!["--rope-scaling", "linear", "--rope-scale", "2"]
        );
        assert!(validated_extra_args("--yarn-ext-factor -1").is_ok());
        for value in ["-1", "0", "4096"] {
            assert!(validated_extra_args(&format!("--reasoning-budget {value}")).is_ok());
        }
        for value in ["-2", "1.5", "2147483648", "--host"] {
            assert!(validated_extra_args(&format!("--reasoning-budget {value}")).is_err());
        }
        for raw in [
            "--host 0.0.0.0",
            "--port=8888",
            "-m other.gguf",
            "--model other.gguf",
            "--mmproj=other.gguf",
            "--ctx-size 99999",
            "--parallel 4",
            "--api-key secret",
            "--jinja",
            "--model-url https://example.com",
            "--rope-scale NaN",
            "--rope-scale inf",
            "--rope-scale --host",
            "--rope-scaling invalid",
            "--rope-scale",
            "--rope-scale 2 --rope-scale=3",
            "--rope-scaling=linear --host=0.0.0.0",
        ] {
            assert!(
                validated_extra_args(raw).is_err(),
                "unexpectedly accepted {raw}"
            );
        }
    }

    fn gguf_architecture_header(architecture: &str) -> Vec<u8> {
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

    #[test]
    fn model_preflight_rejects_incomplete_shards_and_missing_projectors() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("model-00001-of-00002.GGUF");
        let second = dir.path().join("model-00002-of-00002.GGUF");
        let projector = dir.path().join("mmproj-F16.gguf");
        std::fs::write(&first, b"a").unwrap();
        assert!(validate_model_files(first.to_str().unwrap(), None).is_err());
        std::fs::write(&second, b"b").unwrap();
        assert_eq!(
            validate_model_files(second.to_str().unwrap(), None).unwrap(),
            first.to_str().unwrap()
        );
        assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_err());
        // A file named mmproj is not necessarily a projector.
        std::fs::write(&projector, gguf_architecture_header("llama")).unwrap();
        assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_err());
        std::fs::write(&projector, gguf_architecture_header("clip")).unwrap();
        assert!(validate_model_files(first.to_str().unwrap(), projector.to_str()).is_ok());
        assert!(validate_model_files(projector.to_str().unwrap(), None).is_err());
        let renamed = dir.path().join("encoder.gguf");
        std::fs::rename(&projector, &renamed).unwrap();
        assert!(validate_model_files(first.to_str().unwrap(), renamed.to_str()).is_ok());
        assert!(validate_model_files(renamed.to_str().unwrap(), None).is_err());
    }

    #[test]
    fn observed_memory_peaks_are_independent_and_preserve_known_values() {
        let mut peaks = RuntimeMemoryPeaks::default();
        let amd = crate::hardware::AmdProcessMemory {
            vram_bytes: Some(20),
            gtt_bytes: Some(0),
        };
        let gpu = |bytes| crate::hardware::NvidiaProcessMemory {
            gpu_uuid: "GPU-test".into(),
            used_bytes: bytes,
        };
        let win = |dedicated, shared| crate::hardware::WindowsGpuProcessMemory {
            adapter_id: "luid_0x0_0x1_phys_0".into(),
            dedicated_bytes: dedicated,
            shared_bytes: shared,
        };
        peaks.observe(
            100,
            200,
            Some(250),
            Some(&amd),
            &[gpu(Some(80))],
            &[win(Some(90), Some(5))],
        );
        peaks.observe(90, 300, None, None, &[gpu(None)], &[win(None, Some(10))]);
        peaks.observe(
            120,
            250,
            Some(200),
            Some(&crate::hardware::AmdProcessMemory {
                vram_bytes: Some(10),
                gtt_bytes: Some(40),
            }),
            &[gpu(Some(60))],
            &[],
        );
        assert_eq!(peaks.sample_count, 3);
        assert_eq!(peaks.resident_bytes, 120);
        assert_eq!(peaks.virtual_bytes, 300);
        assert_eq!(peaks.macos_physical_footprint_bytes, Some(250));
        assert_eq!(peaks.amd_vram_bytes, Some(20));
        assert_eq!(peaks.amd_gtt_bytes, Some(40));
        assert_eq!(peaks.nvidia_bytes_by_uuid.get("GPU-test"), Some(&80));
        let windows = &peaks.windows_gpu_by_adapter["luid_0x0_0x1_phys_0"];
        assert_eq!(windows.dedicated_bytes, Some(90));
        assert_eq!(windows.shared_bytes, Some(10));
        assert_eq!(RuntimeMemoryHistory::default().peaks.sample_count, 0);
    }

    #[test]
    fn macos_footprint_handles_invalid_pid() {
        assert!(crate::hardware::macos_process_footprint(u32::MAX).is_none());
        assert!(crate::hardware::macos_process_footprint(0).is_none());
        #[cfg(target_os = "macos")]
        assert!(crate::hardware::macos_process_footprint(std::process::id())
            .is_some_and(|bytes| bytes > 0));
    }

    #[test]
    fn process_memory_sampling_handles_missing_pid() {
        assert!(sample_process_memory(u32::MAX).is_none());
        if let Some((resident, _)) = sample_process_memory(std::process::id()) {
            assert!(resident > 0);
        }
    }

    #[test]
    fn prompt_count_cache_is_bounded_and_keys_include_template_options() {
        let base = json!({"model":"local-gguf","messages":[{"role":"user","content":"hello"}]});
        let key = |body: &Value| prompt_count_key(&prompt_template_inputs(body)).unwrap();
        let original = key(&base);
        let mut changed = base.clone();
        changed["temperature"] = json!(0.8);
        changed["max_tokens"] = json!(2048);
        assert_eq!(key(&changed), original);
        changed["chat_template_kwargs"] = json!({"enable_thinking":false});
        assert_ne!(key(&changed), original);
        changed = base.clone();
        changed["tools"] = json!([{"type":"function","function":{"name":"read_file"}}]);
        assert_ne!(key(&changed), original);
        changed = base.clone();
        changed["messages"][0]["content"] = json!("different");
        assert_ne!(key(&changed), original);

        let mut cache = PromptCountCache::default();
        for n in 0..=MAX_PROMPT_COUNTS {
            cache.insert([n as u8; 32], n as u32);
        }
        assert_eq!(cache.entries.len(), MAX_PROMPT_COUNTS);
        assert_eq!(cache.get(&[0; 32]), None);
        assert_eq!(cache.get(&[1; 32]), Some(1));
        cache.insert([1; 32], 42);
        assert_eq!(cache.entries.len(), MAX_PROMPT_COUNTS);
        assert_eq!(cache.get(&[1; 32]), Some(42));
        let oversized = json!({"messages":[{"content":"x".repeat(MAX_TOKENIZER_JSON_BYTES)}]});
        assert!(prompt_count_key(&prompt_template_inputs(&oversized)).is_none());
    }

    #[test]
    fn shared_context_rejects_prompts_without_generation_space() {
        assert!(required_context_permits(32, Some(32), Some(1)).is_err());
        assert!(required_context_permits(32, Some(33), None).is_err());
        assert!(required_context_permits(0, None, None).is_err());
        assert_eq!(
            required_context_permits(32, Some(31), Some(u32::MAX)),
            Ok(32)
        );
        assert_eq!(required_context_permits(32, Some(5), Some(3)), Ok(8));
        assert_eq!(required_context_permits(32, None, Some(1)), Ok(32));
        assert_eq!(required_context_permits(32, Some(0), Some(0)), Ok(1));
    }

    #[tokio::test]
    async fn shared_context_admits_small_requests_and_queues_full_window_requests() {
        let budget = Arc::new(Semaphore::new(32));
        let first = reserve_shared_context(budget.clone(), 32, Some(5), Some(3))
            .await
            .unwrap();
        let mut second = Box::pin(reserve_shared_context(budget.clone(), 32, Some(6), Some(3)));
        let second_permit = match futures_util::poll!(second.as_mut()) {
            std::task::Poll::Ready(Ok(permit)) => permit,
            other => panic!("small request should fit alongside the first: {other:?}"),
        };
        let mut large = Box::pin(reserve_shared_context(
            budget.clone(),
            32,
            Some(26),
            Some(6),
        ));
        assert!(futures_util::poll!(large.as_mut()).is_pending());

        drop(first);
        assert!(futures_util::poll!(large.as_mut()).is_pending());
        drop(second_permit);
        let full = tokio::time::timeout(Duration::from_secs(1), large)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.available_permits(), 0);

        let mut unknown = Box::pin(reserve_shared_context(budget.clone(), 32, None, Some(1)));
        assert!(futures_util::poll!(unknown.as_mut()).is_pending());
        drop(full);
        let _unknown = tokio::time::timeout(Duration::from_secs(1), unknown)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.available_permits(), 0);
    }

    #[test]
    fn sse_preserves_utf8_across_chunk_boundaries() {
        let input = "data: café 🦀\r\n".as_bytes();
        for split in 0..input.len() {
            let mut buffer = Vec::new();
            assert!(take_sse_piece(&mut buffer, &input[..split])
                .unwrap()
                .is_none());
            assert_eq!(
                take_sse_piece(&mut buffer, &input[split..])
                    .unwrap()
                    .unwrap()
                    .trim(),
                "data: café 🦀"
            );
            assert!(buffer.is_empty());
        }
    }

    #[test]
    fn live_sse_framing_rejects_invalid_utf8_and_oversized_lines() {
        let mut buffer = Vec::new();
        assert!(take_sse_piece(&mut buffer, b"data: \xff")
            .unwrap()
            .is_none());
        assert!(take_sse_piece(&mut buffer, b"\n").is_err());
        assert!(buffer.is_empty());
        assert!(take_sse_piece(&mut buffer, &vec![b'x'; MAX_SSE_LINE_BYTES])
            .unwrap()
            .is_none());
        assert!(take_sse_piece(&mut buffer, b"\n").is_err());
        assert_eq!(buffer.len(), MAX_SSE_LINE_BYTES);
    }

    #[tokio::test]
    async fn runtime_monitor_reaps_exited_child_and_releases_state() {
        let manager = LlamaCppManager::new();
        let (config, _) = crate::inference::resolve_load_config_from_profile(
            "unused".into(),
            "monitor-test.gguf",
            crate::inference::ModelTuningProfile::default(),
            Some(8192),
            None,
        );
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "exit", "7"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 7"]);
            command
        };
        let child = command.kill_on_drop(true).spawn().unwrap();
        let identity = Arc::new(());
        *manager.active.lock().await = Some(ActiveRuntime {
            model_id: "local-gguf".into(),
            api_key: None,
            identity: identity.clone(),
            config,
            slots: None,
            shared_context: None,
            port: 12345,
            child,
            _model_file_locks: Vec::new(),
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: MoeOffload::None,
            moe_requested_cpu_layers: Some(0),
            moe_requested_expert_weight_bytes: Some(0),
            mtp_enabled: false,
            memory_history: RuntimeMemoryHistory::default(),
        });
        manager.monitor_runtime(Arc::new(()));
        // A watcher for another generation must not clear this runtime.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(manager.active.lock().await.is_some());
        manager.monitor_runtime(identity);
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if manager.active.lock().await.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("watcher must reap exited runtime");
    }

    #[tokio::test]
    async fn failed_implicit_switch_reports_failed_rollback_without_serving_wrong_model() {
        let manager = LlamaCppManager::new();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("previous.gguf");
        let candidate = dir.path().join("candidate.gguf");
        std::fs::write(&candidate, b"nonempty test model").unwrap();
        let missing_binary = dir
            .path()
            .join("nonexistent-llama-server")
            .to_string_lossy()
            .into_owned();
        let profile = crate::inference::ModelTuningProfile {
            gpu_layers: 0,
            ..Default::default()
        };
        let (previous, _) = crate::inference::resolve_load_config_from_profile(
            missing_binary.clone(),
            missing.to_str().unwrap(),
            profile.clone(),
            Some(8192),
            None,
        );
        let (next, _) = crate::inference::resolve_load_config_from_profile(
            missing_binary,
            candidate.to_str().unwrap(),
            profile,
            Some(8192),
            None,
        );
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "set", "/p", "input="]);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("cat");
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        *manager.active.lock().await = Some(ActiveRuntime {
            model_id: "local-gguf".into(),
            api_key: None,
            identity: Arc::new(()),
            config: previous,
            slots: Some(1),
            shared_context: None,
            port: 12345,
            child,
            _model_file_locks: Vec::new(),
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: MoeOffload::None,
            moe_requested_cpu_layers: Some(0),
            moe_requested_expert_weight_bytes: Some(0),
            mtp_enabled: false,
            memory_history: RuntimeMemoryHistory::default(),
        });
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(
            matches!(manager.lease_for_agent(next.clone(), 1, &cancel).await,
            Err(error) if error == "__CANCELLED__")
        );
        assert!(manager.active.lock().await.is_some());
        cancel.store(false, Ordering::SeqCst);
        let result = manager.lease_for_agent(next, 1, &cancel).await;
        assert!(
            matches!(result, Err(error) if error.contains("Could not restore previous model:"))
        );
        assert!(manager.active.lock().await.is_none());
    }

    #[tokio::test]
    async fn compatible_agent_turns_share_runtime_until_both_leases_drop() {
        let manager = LlamaCppManager::new();
        let (config, _) = crate::inference::resolve_load_config_with_profile(
            "missing-llama-server-for-lease-test".into(),
            "test-model.gguf",
            Some(8192),
            None,
        );

        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "set", "/p", "input="]);
            command.creation_flags(0x0800_0000);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("cat");
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        *manager.active.lock().await = Some(ActiveRuntime {
            model_id: "local-gguf".into(),
            api_key: None,
            identity: Arc::new(()),
            config: config.clone(),
            slots: Some(2),
            shared_context: None,
            port: 12345,
            child,
            _model_file_locks: Vec::new(),
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: MoeOffload::None,
            moe_requested_cpu_layers: Some(0),
            moe_requested_expert_weight_bytes: Some(0),
            mtp_enabled: false,
            memory_history: RuntimeMemoryHistory::default(),
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let first = manager
            .lease_for_agent(config.clone(), 2, &cancel)
            .await
            .unwrap();
        let second = tokio::time::timeout(
            Duration::from_secs(1),
            manager.lease_for_agent(config.clone(), 2, &cancel),
        )
        .await
        .expect("matching config should be admitted beside the first turn")
        .unwrap();
        assert_eq!(first.port, second.port);

        let cancel_waiter = Arc::new(AtomicBool::new(false));
        let mut cancelled_switch =
            Box::pin(manager.lease_for_agent(config.clone(), 1, &cancel_waiter));
        assert!(futures_util::poll!(cancelled_switch.as_mut()).is_pending());
        cancel_waiter.store(true, Ordering::SeqCst);
        assert!(matches!(cancelled_switch.await, Err(err) if err == "__CANCELLED__"));

        let mut switch = Box::pin(manager.lease_for_agent(config, 1, &cancel));
        assert!(futures_util::poll!(switch.as_mut()).is_pending());
        drop(first);
        assert!(futures_util::poll!(switch.as_mut()).is_pending());
        drop(second);
        let result = tokio::time::timeout(Duration::from_secs(2), switch)
            .await
            .expect("reload should proceed once both leases are released");
        assert!(
            result.is_err(),
            "the replacement model is intentionally missing"
        );
        assert!(
            manager.active.lock().await.is_some(),
            "failed preflight must preserve the active child"
        );
        manager.shutdown().await;
    }

    #[test]
    fn plain_requests_reuse_full_window_agent_runtimes_only() {
        assert!(slots_compatible(None, false, None));
        assert!(slots_compatible(Some(2), false, Some(2)));
        assert!(slots_compatible(Some(1), false, None));
        assert!(slots_compatible(Some(0), false, None));
        assert!(slots_compatible(Some(0), true, None));
        // Fixed slots split the context window between sequences.
        assert!(!slots_compatible(Some(2), false, None));
        // Agent turns still need their own slot configuration.
        assert!(!slots_compatible(None, false, Some(1)));
        assert!(!slots_compatible(Some(1), false, Some(2)));
    }

    #[tokio::test]
    async fn workflow_request_reuses_single_slot_agent_runtime() {
        let manager = LlamaCppManager::new();
        let (config, _) = crate::inference::resolve_load_config_from_profile(
            "missing-llama-server-for-lease-test".into(),
            "test-model.gguf",
            crate::inference::ModelTuningProfile::default(),
            Some(8192),
            None,
        );
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "set", "/p", "input="]);
            command.creation_flags(0x0800_0000);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("cat");
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        *manager.active.lock().await = Some(ActiveRuntime {
            model_id: "local-gguf".into(),
            api_key: None,
            identity: Arc::new(()),
            config: config.clone(),
            slots: Some(1),
            shared_context: None,
            port: 12345,
            child,
            _model_file_locks: Vec::new(),
            prompt_counts: PromptCountCache::default(),
            retry_original: None,
            moe_offload: MoeOffload::None,
            moe_requested_cpu_layers: Some(0),
            moe_requested_expert_weight_bytes: Some(0),
            mtp_enabled: false,
            memory_history: RuntimeMemoryHistory::default(),
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let agent = manager
            .lease_for_agent(config.clone(), 1, &cancel)
            .await
            .unwrap();
        // The binary is missing, so a reload would fail: success proves reuse.
        let workflow = tokio::time::timeout(
            Duration::from_secs(1),
            manager.lease_for_request(config, Some(&cancel)),
        )
        .await
        .expect("workflow must share the running agent runtime")
        .unwrap();
        assert_eq!(agent.port, workflow.port);
        drop((agent, workflow));
        manager.shutdown().await;
    }

    #[test]
    fn an_effort_level_the_chat_template_lacks_is_detected_so_it_can_be_dropped() {
        let msg = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh"}}"#;
        let with = json!({"reasoning_effort":"medium","reasoning_budget":4096});
        assert!(rejects_reasoning_effort(400, msg, &with));
        assert!(!rejects_reasoning_effort(500, msg, &with));
        assert!(!rejects_reasoning_effort(
            400,
            msg,
            &json!({"reasoning_budget":4096})
        ));
        assert!(!rejects_reasoning_effort(
            400,
            "context length exceeded",
            &with
        ));
    }

    #[test]
    fn template_specific_levels_are_sent_as_spelled() {
        for (level, budget) in [("xhigh", -1), ("max", -1), ("minimal", 1024)] {
            let mut body = json!({});
            apply_reasoning_options(&mut body, Some(level));
            assert_eq!(body["reasoning_effort"], json!(level));
            assert_eq!(body["reasoning_budget"], json!(budget));
            assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
        }
    }

    #[test]
    fn reasoning_effort_aliases_and_auto_are_handled() {
        for off in ["off", "none", "None", " disabled ", "false", "0"] {
            let mut body = json!({});
            apply_reasoning_options(&mut body, Some(off));
            assert_eq!(
                body["chat_template_kwargs"]["enable_thinking"],
                json!(false),
                "{off}"
            );
            assert_eq!(body["reasoning_budget"], json!(0), "{off}");
        }
        let mut body = json!({});
        apply_reasoning_options(&mut body, Some("HIGH"));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
        assert_eq!(body["reasoning_effort"], json!("high"));
        for auto in [None, Some(""), Some("auto"), Some("whatever")] {
            let mut body = json!({});
            apply_reasoning_options(&mut body, auto);
            assert!(body.get("chat_template_kwargs").is_none(), "{auto:?}");
        }
    }
}
