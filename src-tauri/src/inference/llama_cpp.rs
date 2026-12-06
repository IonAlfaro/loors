mod chat;
mod runtime_load;
mod runtime_monitor;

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
        .map_err(|e| format!("Could not assign a free local port: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("Could not read the local port: {e}"))
}

#[cfg(test)]
mod tests;
