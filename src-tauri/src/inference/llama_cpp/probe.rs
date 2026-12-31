//! What the installed `llama-server` supports, and waits that can be cancelled.

use super::load_plan::{parse_runtime_capabilities, RuntimeCapabilities};
use crate::inference::ModelError;
use std::collections::VecDeque;
use std::net::TcpListener;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::process::Command;

pub(super) async fn runtime_capabilities(binary: &str) -> RuntimeCapabilities {
    type Entry = (
        std::path::PathBuf,
        super::super::ArchitectureFingerprint,
        std::time::Instant,
        RuntimeCapabilities,
    );
    static CACHE: OnceLock<std::sync::Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(VecDeque::new()));
    let canonical = std::fs::canonicalize(binary).ok();
    let before = canonical
        .as_deref()
        .and_then(super::super::architecture_fingerprint);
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
            && super::super::architecture_fingerprint(&path).as_ref() == Some(&fingerprint)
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

pub(super) async fn probe_runtime_capabilities(binary: &str) -> Option<RuntimeCapabilities> {
    let mut command = crate::host_env::host(Command::new(binary));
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

pub(super) fn check_load_cancel(cancel: Option<&Arc<AtomicBool>>) -> Result<(), ModelError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        Err(ModelError::Cancelled)
    } else {
        Ok(())
    }
}

// Use only for read-only/cancellation-safe futures, not child termination or
// the complete runtime replacement transaction.
pub(super) async fn wait_or_cancel<T>(
    future: impl std::future::Future<Output = T>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, ModelError> {
    if let Some(flag) = cancel {
        tokio::select! {
            biased;
            _ = wait_until_cancelled(flag) => Err(ModelError::Cancelled),
            value = future => Ok(value),
        }
    } else {
        Ok(future.await)
    }
}

pub(super) async fn wait_until_cancelled(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    loop {
        if flag.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub(super) fn pick_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Could not assign a free local port: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("Could not read the local port: {e}"))
}
