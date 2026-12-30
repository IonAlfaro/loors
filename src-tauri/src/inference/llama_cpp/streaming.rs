//! Reads the local server's streamed answer and notices when it stops moving.

use super::*;

pub(super) const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_GENERATED_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_TOOL_CALLS: usize = 64;
pub(super) const GENERATION_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

// Transport keepalives and repeated metadata do not count as model progress.
pub(super) struct GenerationWatchdog {
    pub(super) deadline: tokio::time::Instant,
}

impl GenerationWatchdog {
    pub(super) fn new(now: tokio::time::Instant) -> Self {
        Self {
            deadline: now + GENERATION_IDLE_TIMEOUT,
        }
    }

    pub(super) fn progress(&mut self, now: tokio::time::Instant) {
        self.deadline = now + GENERATION_IDLE_TIMEOUT;
    }

    pub(super) fn check(&self, now: tokio::time::Instant) -> Result<(), String> {
        if now >= self.deadline {
            Err("llama-server produced no generation progress for 300 seconds. The request was interrupted; try a shorter context or check the runtime.".into())
        } else {
            Ok(())
        }
    }

    pub(super) async fn next<T>(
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

pub(super) fn append_sse_piece(buffer: &mut Vec<u8>, piece: &[u8]) -> Result<(), String> {
    if piece.len() > MAX_SSE_LINE_BYTES.saturating_sub(buffer.len()) {
        return Err("llama-server SSE line exceeds 2 MiB".into());
    }
    buffer.extend_from_slice(piece);
    Ok(())
}

// Accumulate transport fragments and decode only a complete UTF-8 line.
pub(super) fn take_sse_piece(buffer: &mut Vec<u8>, piece: &[u8]) -> Result<Option<String>, String> {
    append_sse_piece(buffer, piece)?;
    if !piece.ends_with(b"\n") {
        return Ok(None);
    }
    let raw = std::mem::take(buffer);
    String::from_utf8(raw)
        .map(Some)
        .map_err(|_| "Invalid UTF-8 in llama-server SSE stream".into())
}

pub(super) fn count_generated_bytes(total: &mut usize, bytes: usize) -> Result<(), String> {
    if bytes > MAX_GENERATED_BYTES.saturating_sub(*total) {
        return Err("llama-server generated output exceeds 32 MiB".into());
    }
    *total += bytes;
    Ok(())
}

#[derive(Default)]
pub(super) struct ToolCallParts {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) arguments: String,
}

pub(super) const UNADVERTISED_TOOL_ERROR: &str =
    "llama-server requested a function not offered for this turn";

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

pub(super) fn finalize_tool_calls(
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

pub(super) async fn bounded_http_error(mut response: reqwest::Response) -> String {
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
pub(super) struct IdleRuntimeWatchdog {
    pub(super) failures: u8,
    pub(super) next_probe: tokio::time::Instant,
}

impl IdleRuntimeWatchdog {
    const INTERVAL: Duration = Duration::from_secs(15);

    pub(super) fn new() -> Self {
        Self {
            failures: 0,
            next_probe: tokio::time::Instant::now() + Self::INTERVAL,
        }
    }
    pub(super) fn busy(&mut self) {
        self.failures = 0;
        self.next_probe = tokio::time::Instant::now() + Self::INTERVAL;
    }
    pub(super) fn probe_due(&self) -> bool {
        tokio::time::Instant::now() >= self.next_probe
    }
    pub(super) fn record_probe(&mut self, responsive: bool) -> bool {
        self.next_probe = tokio::time::Instant::now() + Self::INTERVAL;
        self.failures = if responsive {
            0
        } else {
            self.failures.saturating_add(1)
        };
        self.failures >= 3
    }
}
