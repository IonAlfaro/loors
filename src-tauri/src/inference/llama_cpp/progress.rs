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
    pub(super) explicit_gpu_oom: bool,
    pub(super) host_memory_failure: bool,
    pub(super) allocation_failure: bool,
    /// When llama-server last said something: it prints a dot for every bit it loads.
    pub(super) last_output: Option<tokio::time::Instant>,
}

impl StartupDiagnostics {
    pub(super) fn record(&mut self, line: String) {
        let lower = line.to_ascii_lowercase();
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
