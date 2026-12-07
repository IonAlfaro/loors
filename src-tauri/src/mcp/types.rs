#![allow(unused_imports)]

use super::*;
use crate::inference::cloud::{
    keyring_reference_parts, read_bound_native_credential, remove_native_credential,
    NativeCredentialTransaction, RETAINED_API_KEY,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Streamable HTTP endpoint. When set, `command`/`args`/`env` are ignored.
    #[serde(default)]
    pub url: String,
    /// OAuth connection id whose token is sent as `Authorization`.
    #[serde(default)]
    pub connection: String,
    /// Extra request headers. Values may use `${ENV_VAR}`; credentials must.
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// This server may live on a private network (the SSRF guard is lifted for it only).
    #[serde(default)]
    pub allow_private_network: bool,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("name", &self.name)
            .field("command", &"<redacted>")
            .field("args", &"<redacted>")
            .field("env", &"<redacted>")
            .field("url", &"<redacted>")
            .field("headers", &"<redacted>")
            .field("allowed_tools", &self.allowed_tools)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

// Best-effort cleanup of descendants remaining in the dedicated Unix group.
// This is lifecycle management, not a sandbox.
#[cfg(unix)]
pub(super) struct McpProcessGroup(pub(super) Option<u32>);

#[cfg(unix)]
impl Drop for McpProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            #[cfg(target_os = "linux")]
            if let Some(group) = rustix::process::Pid::from_raw(pid as i32) {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
            #[cfg(target_os = "macos")]
            if let Ok(group) = i32::try_from(pid) {
                if group > 0 {
                    // SAFETY: negative PID targets the dedicated process group.
                    unsafe {
                        libc::kill(-group, libc::SIGKILL);
                    }
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let _ = std::process::Command::new("/bin/kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

pub(super) struct StdioTransport {
    #[cfg(unix)]
    pub(super) process_group: McpProcessGroup,
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: BufReader<ChildStdout>,
}

/// MCP "Streamable HTTP": every message is a POST; the answer is JSON or an SSE stream.
pub(super) struct HttpTransport {
    pub(super) client: reqwest::Client,
    pub(super) url: reqwest::Url,
    pub(super) headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    pub(super) connection: String,
    pub(super) session_id: Option<String>,
    pub(super) protocol_version: Option<String>,
}

pub(super) enum Transport {
    Stdio(Box<StdioTransport>),
    Http(HttpTransport),
}

pub struct McpSession {
    pub server_name: String,
    pub(super) transport: Transport,
    pub(super) next_id: u64,
    pub(super) terminated: bool,
    pub(super) request_in_flight: bool,
    pub(super) configured_tools: Vec<String>,
    pub(super) discovered_tools: std::collections::HashSet<String>,
}

pub(super) const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
pub(super) const MCP_HTTP_MAX_RESPONSE: usize = 8 * 1024 * 1024;
