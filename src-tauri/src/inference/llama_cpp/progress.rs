//! Progress of a load, read from what the server prints.

use serde::Serialize;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct ModelLoadProgressEvent {
    pub stage: String,
    pub model_name: String,
    pub percent: Option<u8>,
    pub message: String,
}

pub(super) type LoadListener = Arc<dyn Fn(ModelLoadProgressEvent) + Send + Sync>;
pub(super) static MODEL_LOAD_LISTENER: OnceLock<std::sync::Mutex<Option<LoadListener>>> =
    OnceLock::new();

pub fn set_model_load_listener<F>(f: F)
where
    F: Fn(ModelLoadProgressEvent) + Send + Sync + 'static,
{
    let cell = MODEL_LOAD_LISTENER.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(Arc::new(f));
    }
}

pub(super) fn emit_load_progress(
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
pub(super) struct LoadProgressGate(pub(super) Arc<std::sync::Mutex<bool>>);

impl LoadProgressGate {
    pub(super) fn new() -> Self {
        Self(Arc::new(std::sync::Mutex::new(true)))
    }
    pub(super) fn close(&self) {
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

pub(super) fn emit_stderr_progress(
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

pub(super) const MAX_STDERR_LINE: usize = 4096;
pub(super) const MAX_STDERR_TAIL: usize = 20;

#[derive(Default)]
pub(super) struct BoundedStderrLine {
    pub(super) bytes: Vec<u8>,
    pub(super) truncated: bool,
}

impl BoundedStderrLine {
    pub(super) fn push(&mut self, byte: u8) -> Option<String> {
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
    pub(super) fn finish(&mut self) -> Option<String> {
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
pub(super) struct StartupDiagnostics {
    pub(super) tail: Vec<String>,
    pub(super) gpu_memory_failure: bool,
    pub(super) vulkan_device_lost: bool,
    pub(super) buffers: super::metrics::RuntimeBuffers,
    pub(super) explicit_gpu_oom: bool,
    pub(super) host_memory_failure: bool,
    pub(super) allocation_failure: bool,
    /// When llama-server last said something: it prints a dot for every bit it loads.
    pub(super) last_output: Option<tokio::time::Instant>,
}

impl StartupDiagnostics {
    pub(super) fn record(&mut self, line: String) {
        self.record_buffer(&line);
        let lower = line.to_ascii_lowercase();
        self.vulkan_device_lost |= lower.contains("ggml_vulkan: device lost");
        let oom = [
            "out of memory",
            "out_of_memory",
            "outofmemory",
            // How the Vulkan backend of llama.cpp spells it: `ErrorOutOfDeviceMemory`.
            "outofdevicememory",
            "outofhostmemory",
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
                || lower.contains("outofhostmemory")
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
                    "devicememory",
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

    fn record_buffer(&mut self, line: &str) {
        let Some((label, size)) = line.split_once(" buffer size =") else {
            return;
        };
        let target = if label.contains("load_tensors:") && label.ends_with(" model") {
            &mut self.buffers.weights_bytes
        } else if (label.contains("llama_kv_cache:") && label.ends_with(" KV"))
            || (label.contains("llama_memory_recurrent:") && label.ends_with(" RS"))
        {
            &mut self.buffers.context_bytes
        } else if label.contains("sched_reserve:") && label.ends_with(" compute") {
            &mut self.buffers.compute_bytes
        } else {
            return;
        };
        let mut size = size.split_whitespace();
        if let (Some(value), Some("MiB")) = (size.next(), size.next()) {
            if let Ok(mib) = value.parse::<f64>() {
                if mib.is_finite() && mib > 0.0 {
                    *target = target.saturating_add((mib * 1048576.0).round() as u64);
                }
            }
        }
    }

    pub(super) fn retryable_gpu_oom(&self) -> bool {
        self.explicit_gpu_oom && !self.host_memory_failure
    }

    pub(super) fn hint(&self) -> &'static str {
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

    pub(super) fn report(&self) -> String {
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

pub(super) async fn finish_startup_diagnostics(reader: &mut Option<tokio::task::JoinHandle<()>>) {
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

#[cfg(test)]
#[test]
fn vulkan_running_out_of_memory_is_recognised() {
    let mut device = StartupDiagnostics::default();
    device.record("ggml_vulkan: vk::Device::allocateMemory: ErrorOutOfDeviceMemory".into());
    assert!(device.retryable_gpu_oom());
    let mut host = StartupDiagnostics::default();
    host.record("ggml_vulkan: vk::Device::allocateMemory: ErrorOutOfHostMemory".into());
    assert!(host.host_memory_failure && !host.retryable_gpu_oom());
}

#[cfg(test)]
#[test]
fn vulkan_device_loss_is_distinct_from_a_generic_compute_error() {
    let mut diagnostics = StartupDiagnostics::default();
    diagnostics.record("E srv decode: Compute error.".into());
    assert!(!diagnostics.vulkan_device_lost);
    diagnostics.record("E ggml_vulkan: device lost on Vulkan0".into());
    assert!(diagnostics.vulkan_device_lost);
}

#[cfg(test)]
#[test]
fn reported_model_context_and_compute_buffers_are_counted_separately() {
    const MIB: u64 = 1024 * 1024;
    let mut startup = StartupDiagnostics::default();
    for line in [
        "0.05.307.973 I load_tensors: CPU model buffer size = 12433.69 MiB",
        "0.05.307.974 I load_tensors: Vulkan0 model buffer size = 24098.30 MiB",
        "0.15.670.973 I llama_kv_cache: Vulkan0 KV buffer size = 1088.00 MiB",
        "0.15.676.326 I llama_memory_recurrent: Vulkan0 RS buffer size = 54.19 MiB",
        "0.15.703.336 I llama_kv_cache: Vulkan0 KV buffer size = 272.00 MiB",
        "0.15.874.068 I sched_reserve: Vulkan0 compute buffer size = 997.70 MiB",
        "0.15.874.072 I sched_reserve: Vulkan_Host compute buffer size = 286.03 MiB",
        "0.15.703.449 I init_rotation: Vulkan0 rotation buffer size = 0.50 MiB",
    ] {
        startup.record(line.to_owned());
    }
    assert_eq!(startup.buffers.weights_bytes / MIB, 36531);
    assert_eq!(startup.buffers.context_bytes / MIB, 1414);
    assert_eq!(startup.buffers.compute_bytes / MIB, 1283);
}
