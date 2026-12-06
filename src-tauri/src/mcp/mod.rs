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
struct McpProcessGroup(Option<u32>);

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

struct StdioTransport {
    #[cfg(unix)]
    process_group: McpProcessGroup,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// MCP "Streamable HTTP": every message is a POST; the answer is JSON or an SSE stream.
struct HttpTransport {
    client: reqwest::Client,
    url: reqwest::Url,
    headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    connection: String,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

enum Transport {
    Stdio(Box<StdioTransport>),
    Http(HttpTransport),
}

pub struct McpSession {
    pub server_name: String,
    transport: Transport,
    next_id: u64,
    terminated: bool,
    request_in_flight: bool,
    configured_tools: Vec<String>,
    discovered_tools: std::collections::HashSet<String>,
}

const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const MCP_HTTP_MAX_RESPONSE: usize = 8 * 1024 * 1024;

impl McpSession {
    pub async fn connect(config: &McpServerConfig, workspace: &str) -> Result<Self, String> {
        if crate::tools::commands::isolated_tools_required() {
            return Err("MCP server launch disabled by isolated tools policy".into());
        }
        let transport = if config.url.trim().is_empty() {
            Transport::Stdio(Box::new(Self::spawn_stdio(config, workspace).await?))
        } else {
            Transport::Http(Self::prepare_http(config).await?)
        };
        let mut session = Self {
            server_name: sanitize_server_name(&config.name),
            transport,
            next_id: 1,
            terminated: false,
            request_in_flight: false,
            configured_tools: config.allowed_tools.clone(),
            discovered_tools: std::collections::HashSet::new(),
        };

        // MCP JSON-RPC 2.0 initialize handshake
        let init_resp = session
            .request(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "loors-studio",
                        "version": "0.1.0"
                    }
                }),
            )
            .await?;

        if let Transport::Http(http) = &mut session.transport {
            http.protocol_version = Some(
                init_resp
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(MCP_PROTOCOL_VERSION)
                    .to_string(),
            );
        }
        session
            .notify("notifications/initialized", json!({}))
            .await?;

        Ok(session)
    }

    async fn spawn_stdio(
        config: &McpServerConfig,
        workspace: &str,
    ) -> Result<StdioTransport, String> {
        if config.command.trim().is_empty() {
            return Err(format!("MCP '{}' sin comando configurado.", config.name));
        }

        let mut cmd = Command::new(&config.command);
        // Do not expose application credentials to every configured server.
        cmd.env_clear();
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "PATHEXT",
            "COMSPEC",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);
        #[cfg(unix)]
        cmd.process_group(0);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        if !workspace.trim().is_empty() && workspace != "." {
            cmd.current_dir(workspace);
        }

        let credential_config = config.clone();
        let (arguments, environment) = tokio::task::spawn_blocking(move || {
            let mut credential_config = credential_config;
            credential_config.args = resolve_mcp_arguments(&credential_config)?;
            let mut resolved = HashMap::new();
            for (key, value) in &credential_config.env {
                validate_mcp_env(key, value)?;
                let value = resolve_mcp_env(&credential_config, key, value)?;
                let expanded = expand_env_vars(&value)?;
                validate_mcp_env(key, &expanded)?;
                resolved.insert(key.clone(), expanded);
            }
            Ok::<_, String>((credential_config.args, resolved))
        })
        .await
        .map_err(|_| "Cannot resolve MCP credentials")??;
        cmd.args(arguments).envs(environment);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("No se pudo arrancar servidor MCP '{}': {e}", config.name))?;

        #[cfg(unix)]
        let process_group = McpProcessGroup(child.id());
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP stdin no disponible".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP stdout no disponible".to_string())?;
        Ok(StdioTransport {
            #[cfg(unix)]
            process_group,
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    async fn prepare_http(config: &McpServerConfig) -> Result<HttpTransport, String> {
        use reqwest::header::{HeaderName, HeaderValue};
        if config.headers.len() > 32 {
            return Err("Too many MCP headers".into());
        }
        let mut headers = Vec::new();
        for (name, value) in &config.headers {
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "host"
                    | "content-length"
                    | "content-type"
                    | "accept"
                    | "transfer-encoding"
                    | "connection"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
            ) || (lower == "authorization" && !config.connection.trim().is_empty())
            {
                return Err(format!("MCP header '{name}' is managed by Loors"));
            }
            if ["auth", "key", "token", "secret", "cookie"]
                .iter()
                .any(|w| lower.contains(w))
                && !value.contains("${")
            {
                return Err(format!(
                    "MCP header '{name}' carries a credential: use a ${{ENV_VAR}} reference"
                ));
            }
            let expanded = expand_env_vars(value)?;
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("Invalid MCP header name '{name}'"))?;
            let mut header_value = HeaderValue::from_str(&expanded)
                .map_err(|_| format!("Invalid value for MCP header '{name}'"))?;
            header_value.set_sensitive(true);
            headers.push((header_name, header_value));
        }
        let force_block = std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let env_allow = std::env::var("LOORS_HTTP_ALLOW_PRIVATE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let allow_private = !force_block && (env_allow || config.allow_private_network);
        let url = crate::engine::executor::validate_outbound_http_url(&config.url, allow_private)
            .await
            .map_err(|e| format!("MCP '{}': {e}", config.name))?;
        let loopback = crate::email::is_loopback_host(url.host_str().unwrap_or(""));
        if url.scheme() != "https"
            && !loopback
            && !(allow_private && config.connection.trim().is_empty())
        {
            return Err("MCP over plain http is only allowed for loopback or an explicitly private server without OAuth".into());
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("loors-studio/0.1")
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Cannot initialize the MCP HTTP client".to_string())?;
        Ok(HttpTransport {
            client,
            url,
            headers,
            connection: config.connection.trim().to_string(),
            session_id: None,
            protocol_version: None,
        })
    }

    pub async fn list_tools(&mut self, allowlist: &[String]) -> Result<Vec<McpToolInfo>, String> {
        self.discovered_tools.clear();
        let resp = self.request("tools/list", json!({})).await?;
        let tools_arr = resp
            .get("tools")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut tools = Vec::new();
        if tools_arr.len() > 512 {
            return Err("MCP tool count exceeds limit".into());
        }
        for item in tools_arr {
            let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
            {
                continue;
            }
            if !self.configured_tools.is_empty() && !self.configured_tools.iter().any(|a| a == name)
            {
                continue;
            }
            if !allowlist.is_empty() && !allowlist.iter().any(|a| a == name) {
                continue;
            }
            let description = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let input_schema = item
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            if !self.discovered_tools.insert(name.to_owned()) {
                continue;
            }
            tools.push(McpToolInfo {
                name: name.to_string(),
                description,
                input_schema,
            });
        }
        Ok(tools)
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<String, String> {
        if self.request_in_flight {
            self.terminate();
        }
        if self.terminated {
            return Err("MCP session unavailable; previous operation may have executed. Do not retry without verifying its outcome".into());
        }
        if !self.discovered_tools.contains(name)
            || (!self.configured_tools.is_empty()
                && !self.configured_tools.iter().any(|a| a == name))
        {
            return Err("MCP tool is not authorized for this session".into());
        }
        if !arguments.is_object() {
            return Err("MCP arguments must be an object".into());
        }
        self.request_in_flight = true;
        let result = self
            .request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments
                }),
            )
            .await;
        self.request_in_flight = false;
        let resp = result.map_err(|error| {
            if self.terminated {
                format!("{error}; operation outcome unknown, verify before retrying")
            } else {
                error
            }
        })?;

        if resp.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err("MCP tool reported failure".into());
        }
        if let Some(content_arr) = resp.get("content").and_then(|v| v.as_array()) {
            let parts: Vec<String> = content_arr
                .iter()
                .filter_map(|c| {
                    c.get("text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| Some(c.to_string()))
                })
                .collect();
            return Ok(parts.join("\n"));
        }

        Ok(resp.to_string())
    }

    async fn send_message(&mut self, msg: Value) -> Result<(), String> {
        if self.terminated {
            return Err("MCP session has terminated; reconnect required".into());
        }
        let line = format!("{}\n", msg);
        if line.len() > 2 * 1024 * 1024 {
            return Err("MCP request exceeds size limit".into());
        }
        let Transport::Stdio(stdio) = &mut self.transport else {
            return Err("MCP message sent on the wrong transport".into());
        };
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            stdio.stdin.write_all(line.as_bytes()).await?;
            stdio.stdin.flush().await
        })
        .await;
        match result {
            Ok(Ok(())) => Ok(()),
            _ => {
                self.terminate();
                Err("MCP write failed or timed out".into())
            }
        }
    }

    pub(crate) fn abort(&mut self) {
        self.terminate();
    }

    fn terminate(&mut self) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        self.discovered_tools.clear();
        match &mut self.transport {
            Transport::Stdio(stdio) => {
                #[cfg(unix)]
                {
                    let group = std::mem::replace(&mut stdio.process_group, McpProcessGroup(None));
                    drop(group);
                }
                let _ = stdio.child.start_kill();
            }
            Transport::Http(http) => {
                // Tell the server the session is over; best effort, never blocks.
                if let (Some(id), Ok(handle)) = (
                    http.session_id.take(),
                    tokio::runtime::Handle::try_current(),
                ) {
                    let (client, url, headers) =
                        (http.client.clone(), http.url.clone(), http.headers.clone());
                    let connection = http.connection.clone();
                    handle.spawn(async move {
                        let mut request = client.delete(url.clone()).header("Mcp-Session-Id", id);
                        for (name, value) in headers {
                            request = request.header(name, value);
                        }
                        if !connection.is_empty() {
                            if let Ok(Some(auth)) =
                                crate::connections::authorization_for(&connection, &url).await
                            {
                                request = request.header(reqwest::header::AUTHORIZATION, auth);
                            }
                        }
                        let _ = request.send().await;
                    });
                }
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if matches!(self.transport, Transport::Http(_)) {
            return self.http_exchange(msg, None).await.map(|_| ());
        }
        self.send_message(msg).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("MCP request ID exhausted")?;
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if matches!(self.transport, Transport::Http(_)) {
            return match self.http_exchange(msg, Some(id)).await {
                Ok(Some(value)) => Ok(value),
                Ok(None) => Err("Missing MCP result".into()),
                Err(error) => {
                    self.terminate();
                    Err(error)
                }
            };
        }
        self.send_message(msg).await?;
        let Transport::Stdio(stdio) = &mut self.transport else {
            unreachable!()
        };
        let read_fut = async {
            let mut raw = Vec::new();
            let mut total = 0usize;
            loop {
                let buf = stdio
                    .stdout
                    .fill_buf()
                    .await
                    .map_err(|_| "MCP read failed")?;
                if buf.is_empty() {
                    return Err("MCP stdout closed".into());
                }
                let end = buf.iter().position(|&b| b == b'\n').map(|i| i + 1);
                let n = end.unwrap_or(buf.len());
                total = total.saturating_add(n);
                if n > (2usize * 1024 * 1024).saturating_sub(raw.len()) || total > 8 * 1024 * 1024 {
                    return Err("MCP response exceeds size limit".into());
                }
                raw.extend_from_slice(&buf[..n]);
                stdio.stdout.consume(n);
                if end.is_none() {
                    continue;
                }
                let parsed = serde_json::from_slice::<Value>(&raw);
                raw.clear();
                let Ok(val) = parsed else {
                    continue;
                };
                if val.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                    continue;
                }
                if val.get("id").and_then(Value::as_u64) == Some(id) {
                    if val.get("error").is_some() {
                        return Err("MCP server returned an error".into());
                    }
                    return val
                        .get("result")
                        .cloned()
                        .ok_or_else(|| "Missing MCP result".into());
                }
            }
        };
        match tokio::time::timeout(Duration::from_secs(20), read_fut).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => {
                self.terminate();
                Err(error)
            }
            Err(_) => {
                self.terminate();
                Err("MCP response timed out".into())
            }
        }
    }

    /// POSTs one message. With `expect_id` it returns that request's `result`
    /// (read from a JSON body or from an SSE stream); notifications return `None`.
    async fn http_exchange(
        &mut self,
        msg: Value,
        expect_id: Option<u64>,
    ) -> Result<Option<Value>, String> {
        if self.terminated {
            return Err("MCP session has terminated; reconnect required".into());
        }
        let body = msg.to_string();
        if body.len() > 2 * 1024 * 1024 {
            return Err("MCP request exceeds size limit".into());
        }
        let Transport::Http(http) = &mut self.transport else {
            return Err("MCP message sent on the wrong transport".into());
        };
        let mut retried = false;
        loop {
            let mut request = http
                .client
                .post(http.url.clone())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header(
                    reqwest::header::ACCEPT,
                    "application/json, text/event-stream",
                );
            for (name, value) in &http.headers {
                request = request.header(name.clone(), value.clone());
            }
            if let Some(id) = &http.session_id {
                request = request.header("Mcp-Session-Id", id.as_str());
            }
            if let Some(version) = &http.protocol_version {
                request = request.header("MCP-Protocol-Version", version.as_str());
            }
            if !http.connection.is_empty() {
                let auth = crate::connections::authorization_for(&http.connection, &http.url).await?
                    .ok_or_else(|| format!("Connection '{}' is not allowed to send its token to this MCP server; add the host to allowedHosts", http.connection))?;
                let mut value = reqwest::header::HeaderValue::from_str(&auth)
                    .map_err(|_| "Invalid access token".to_string())?;
                value.set_sensitive(true);
                request = request.header(reqwest::header::AUTHORIZATION, value);
            }
            let mut response = request
                .body(body.clone())
                .send()
                .await
                .map_err(|e| format!("MCP HTTP request failed: {}", e.without_url()))?;
            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED
                && !http.connection.is_empty()
                && !retried
            {
                // The token was refused before anything ran: renew it and try once more.
                crate::connections::invalidate(&http.connection).await;
                retried = true;
                continue;
            }
            if status == reqwest::StatusCode::NOT_FOUND && http.session_id.is_some() {
                return Err("MCP session expired on the server; reconnect required".into());
            }
            if !status.is_success() {
                return Err(format!("MCP HTTP error {}", status.as_u16()));
            }
            if let Some(id) = response
                .headers()
                .get("Mcp-Session-Id")
                .and_then(|v| v.to_str().ok())
            {
                if id.is_empty()
                    || id.len() > 256
                    || !id.bytes().all(|b| (0x21..=0x7e).contains(&b))
                {
                    return Err("Invalid Mcp-Session-Id from the server".into());
                }
                http.session_id = Some(id.to_string());
            }
            let Some(expected) = expect_id else {
                return Ok(None);
            };
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            if content_type.starts_with("application/json") {
                let mut raw = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "MCP HTTP read failed".to_string())?
                {
                    if raw.len() + chunk.len() > MCP_HTTP_MAX_RESPONSE {
                        return Err("MCP response exceeds size limit".into());
                    }
                    raw.extend_from_slice(&chunk);
                }
                let value: Value = serde_json::from_slice(&raw)
                    .map_err(|_| "Invalid MCP JSON response".to_string())?;
                let items = match value {
                    Value::Array(items) => items,
                    single => vec![single],
                };
                for item in items {
                    if let Some(result) = Self::answer_for(&item, expected)? {
                        return Ok(Some(result));
                    }
                }
                return Err("MCP response did not answer the request".into());
            }
            if content_type.starts_with("text/event-stream") {
                let mut pending: Vec<u8> = Vec::new();
                let mut total = 0usize;
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "MCP stream read failed".to_string())?
                {
                    total += chunk.len();
                    if total > MCP_HTTP_MAX_RESPONSE {
                        return Err("MCP response exceeds size limit".into());
                    }
                    pending.extend_from_slice(&chunk);
                    while let Some((end, skip)) = Self::sse_event_end(&pending) {
                        let event: Vec<u8> = pending.drain(..end + skip).collect();
                        let text = String::from_utf8_lossy(&event[..end]).replace("\r\n", "\n");
                        let data: Vec<&str> = text
                            .lines()
                            .filter_map(|l| l.strip_prefix("data:"))
                            .map(|d| d.strip_prefix(' ').unwrap_or(d))
                            .collect();
                        if data.is_empty() {
                            continue;
                        }
                        let Ok(item) = serde_json::from_str::<Value>(&data.join("\n")) else {
                            continue;
                        };
                        if let Some(result) = Self::answer_for(&item, expected)? {
                            return Ok(Some(result));
                        }
                    }
                }
                return Err("MCP stream ended without a response".into());
            }
            return Err("Unsupported MCP response content type".into());
        }
    }

    /// `Ok(Some(result))` for the answer to `expected`, `Ok(None)` for anything else
    /// (server notifications and requests are ignored: this client offers no capabilities).
    fn answer_for(item: &Value, expected: u64) -> Result<Option<Value>, String> {
        if item.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || item.get("id").and_then(Value::as_u64) != Some(expected)
            || item.get("method").is_some()
        {
            return Ok(None);
        }
        if item.get("error").is_some() {
            return Err("MCP server returned an error".into());
        }
        item.get("result")
            .cloned()
            .map(Some)
            .ok_or_else(|| "Missing MCP result".into())
    }

    /// Offset of the first blank line (event boundary) and the length of that separator.
    fn sse_event_end(buf: &[u8]) -> Option<(usize, usize)> {
        let lf = buf.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2));
        let crlf = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| (i, 4));
        match (lf, crlf) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (a, b) => a.or(b),
        }
    }
}

pub fn mcp_prefixed_tool_name(server: &str, tool: &str) -> String {
    format!("mcp__{}__{}", sanitize_server_name(server), tool)
}

pub fn sanitize_server_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "server".to_string()
    } else {
        trimmed.to_string()
    }
}

fn expand_env_vars(input: &str) -> Result<String, String> {
    expand_env_vars_with(input, |name| std::env::var(name).ok())
}

fn expand_env_vars_with(
    input: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let mut out = String::new();
    let mut remaining = input;
    while let Some(start) = remaining.find("${") {
        out.push_str(&remaining[..start]);
        let rest = &remaining[start + 2..];
        let end = rest
            .find('}')
            .ok_or("Malformed MCP environment reference")?;
        let name = &rest[..end];
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err("Invalid MCP environment reference".into());
        }
        let value = lookup(name).ok_or("Configured MCP environment variable is unavailable")?;
        if value.len() > 4096usize.saturating_sub(out.len()) || value.contains('\0') {
            return Err("Invalid or oversized MCP environment expansion".into());
        }
        out.push_str(&value);
        remaining = &rest[end + 1..];
    }
    out.push_str(remaining);
    if out.len() > 4096 || out.contains('\0') {
        return Err("Invalid or oversized MCP environment expansion".into());
    }
    Ok(out)
}

pub async fn probe_mcp_server(
    config: McpServerConfig,
    workspace: String,
) -> Result<Vec<McpToolInfo>, String> {
    let mut session = McpSession::connect(&config, &workspace).await?;
    session.list_tools(&config.allowed_tools).await
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedMcpServer {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub connection: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub allow_private_network: bool,
}

impl std::fmt::Debug for SavedMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedMcpServer")
            .field("name", &self.name)
            .field("command", &"<redacted>")
            .field("args", &"<redacted>")
            .field("env", &"<redacted>")
            .field("allowed_tools", &self.allowed_tools)
            .finish()
    }
}

fn default_true() -> bool {
    true
}

impl SavedMcpServer {
    pub fn to_config(&self) -> McpServerConfig {
        McpServerConfig {
            name: self.name.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            allowed_tools: self.allowed_tools.clone(),
            url: self.url.clone(),
            connection: self.connection.clone(),
            headers: self.headers.clone(),
            allow_private_network: self.allow_private_network,
        }
    }
}

fn mcp_servers_path() -> std::path::PathBuf {
    crate::loors_data_dir().join("mcp_servers.json")
}

fn legacy_mcp_servers_path() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("mcp_servers.json")
}

static MCP_CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn mcp_env_binding(config: &McpServerConfig, key: &str) -> String {
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_vec(&(
        "loors-mcp-env-v1",
        &config.name,
        &config.command,
        &config.args,
        key,
    ))
    .expect("serializing credential identity");
    hex::encode(Sha256::digest(identity))
}

// Bind each stored argument to the executable, server name, vector length,
// and position. Environment bindings continue to use the resolved argument
// vector so changing an executable argument invalidates retained secrets.
fn mcp_arg_binding(config: &McpServerConfig, index: usize) -> String {
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_vec(&(
        "loors-mcp-arg-v1",
        &config.name,
        &config.command,
        config.args.len(),
        index,
    ))
    .expect("serializing argument identity");
    hex::encode(Sha256::digest(identity))
}

fn resolve_mcp_arguments(config: &McpServerConfig) -> Result<Vec<String>, String> {
    if config.args.len() > 128 {
        return Err("Too many MCP arguments".into());
    }
    config
        .args
        .iter()
        .enumerate()
        .map(|(index, value)| {
            if value == RETAINED_API_KEY {
                return Err("Unresolved MCP argument placeholder".into());
            }
            let decoded = if value.starts_with("keyring:") {
                let encoded = read_bound_native_credential(&mcp_arg_binding(config, index), value)?;
                let encoded = encoded
                    .strip_prefix("mcp-arg-v1:")
                    .ok_or("Invalid MCP argument format")?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| "Invalid MCP argument encoding")?;
                String::from_utf8(bytes).map_err(|_| "Invalid MCP argument text")?
            } else {
                value.clone()
            };
            if decoded.len() > 4096 || decoded.contains('\0') {
                return Err("Invalid or oversized MCP argument".into());
            }
            Ok(decoded)
        })
        .collect()
}

fn validate_mcp_env(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty()
        || key.len() > 256
        || key.contains('=')
        || key.contains('\0')
        || value.contains('\0')
        || value.len() > 4096
    {
        return Err("Invalid or oversized MCP environment variable".into());
    }
    Ok(())
}

fn resolve_mcp_env(config: &McpServerConfig, key: &str, value: &str) -> Result<String, String> {
    if value == RETAINED_API_KEY {
        return Err("Unresolved MCP credential placeholder".into());
    }
    if value.starts_with("keyring:") {
        let encoded = read_bound_native_credential(&mcp_env_binding(config, key), value)?;
        let encoded = encoded
            .strip_prefix("mcp-v1:")
            .ok_or("Invalid MCP credential format")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| "Invalid MCP credential encoding")?;
        let decoded = String::from_utf8(bytes).map_err(|_| "Invalid MCP credential text")?;
        validate_mcp_env(key, &decoded)?;
        return Ok(decoded);
    }
    Ok(value.to_owned())
}

fn mcp_native_references(servers: &[SavedMcpServer]) -> std::collections::HashSet<String> {
    let mut refs = std::collections::HashSet::new();
    for server in servers {
        let mut config = server.to_config();
        for (index, value) in config.args.iter().enumerate() {
            if keyring_reference_parts(value)
                .is_some_and(|(binding, _)| binding == mcp_arg_binding(&config, index))
            {
                refs.insert(value.clone());
            }
        }
        if let Ok(arguments) = resolve_mcp_arguments(&config) {
            config.args = arguments;
            for (key, value) in &server.env {
                if keyring_reference_parts(value)
                    .is_some_and(|(binding, _)| binding == mcp_env_binding(&config, key))
                {
                    refs.insert(value.clone());
                }
            }
        }
    }
    refs
}

pub fn load_saved_mcp_servers() -> Vec<SavedMcpServer> {
    let path = mcp_servers_path();
    let legacy = legacy_mcp_servers_path();
    static LAST_ATTEMPT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if let Ok(mut last) = LAST_ATTEMPT.try_lock() {
        if last.is_none_or(|attempt| attempt.elapsed() >= Duration::from_secs(60)) {
            if let Ok(_guard) = MCP_CONFIG_LOCK.lock() {
                let old = if path.exists() {
                    load_mcp_servers_from(&path)
                } else {
                    load_mcp_servers_from(&legacy)
                };
                if old.iter().any(|server| {
                    server
                        .env
                        .values()
                        .chain(server.args.iter())
                        .any(|v| !v.is_empty() && !v.starts_with("keyring:"))
                }) && save_mcp_servers_to(&path, &old).is_err()
                {
                    eprintln!(
                        "Loors: MCP credential migration failed; previous settings preserved"
                    );
                }
                *last = Some(std::time::Instant::now());
            }
        }
    }
    if path.exists() {
        load_mcp_servers_from(&path)
    } else {
        load_mcp_servers_from(&legacy)
    }
}

pub fn public_mcp_servers() -> Vec<SavedMcpServer> {
    let mut servers = load_saved_mcp_servers();
    for server in &mut servers {
        for value in server.env.values_mut() {
            if !value.is_empty() {
                *value = RETAINED_API_KEY.into();
            }
        }
        for arg in &mut server.args {
            *arg = RETAINED_API_KEY.into();
        }
    }
    servers
}

fn restore_mcp_public_config(
    config: &mut McpServerConfig,
    old: Option<&SavedMcpServer>,
) -> Result<(), String> {
    if config.args.iter().any(|a| a.starts_with("keyring:")) {
        return Err("Internal MCP argument references cannot be supplied directly".into());
    }
    let retains_args = config.args.iter().any(|a| a == RETAINED_API_KEY);
    let retains_env = config.env.values().any(|v| v == RETAINED_API_KEY);
    if retains_args || retains_env {
        let old = old.ok_or("No saved MCP configuration for retained values")?;
        if old.command != config.command || old.name != config.name {
            return Err(
                "Re-enter MCP credentials and arguments after changing server identity".into(),
            );
        }
        if retains_args && config.args.len() != old.args.len() {
            return Err("Invalid retained MCP arguments".into());
        }
        for (index, arg) in config.args.iter_mut().enumerate() {
            if arg == RETAINED_API_KEY {
                *arg = old.args[index].clone();
            }
        }
        if retains_env && config.args != old.args {
            return Err("Re-enter MCP credentials after changing arguments".into());
        }
        for (key, value) in &mut config.env {
            if value == RETAINED_API_KEY {
                *value = old
                    .env
                    .get(key)
                    .ok_or("No saved MCP environment value")?
                    .clone();
            } else if value.starts_with("keyring:") {
                return Err("Internal credential references cannot be supplied directly".into());
            }
        }
    } else if config.env.values().any(|v| v.starts_with("keyring:")) {
        return Err("Internal credential references cannot be supplied directly".into());
    }
    Ok(())
}

pub fn save_public_mcp_servers(servers: &[SavedMcpServer]) -> Result<(), String> {
    let _ = load_saved_mcp_servers();
    let _guard = MCP_CONFIG_LOCK
        .lock()
        .map_err(|_| "MCP configuration lock unavailable")?;
    let path = mcp_servers_path();
    let old = load_mcp_servers_from(&path);
    let mut restored = servers.to_vec();
    let mut ids = std::collections::HashSet::new();
    for server in &mut restored {
        if !ids.insert(server.id.clone()) {
            return Err("Duplicate MCP server ID".into());
        }
        let mut config = server.to_config();
        restore_mcp_public_config(&mut config, old.iter().find(|entry| entry.id == server.id))?;
        server.args = config.args;
        server.env = config.env;
    }
    save_mcp_servers_to(&path, &restored)
}

pub async fn probe_public_mcp_server(
    mut config: McpServerConfig,
    workspace: String,
) -> Result<Vec<McpToolInfo>, String> {
    let old = tokio::task::spawn_blocking(load_saved_mcp_servers)
        .await
        .map_err(|_| "Cannot load MCP configuration")?;
    let mut matches = old
        .iter()
        .filter(|entry| entry.name == config.name && entry.command == config.command);
    let first = matches.next();
    if matches.next().is_some()
        && (config.args.iter().any(|a| a == RETAINED_API_KEY)
            || config.env.values().any(|v| v == RETAINED_API_KEY))
    {
        return Err("Ambiguous MCP server identity".into());
    }
    restore_mcp_public_config(&mut config, first)?;
    probe_mcp_server(config, workspace).await
}

const MAX_MCP_CONFIG_BYTES: usize = 1024 * 1024;

fn load_mcp_servers_from(path: &std::path::Path) -> Vec<SavedMcpServer> {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_MCP_CONFIG_BYTES as u64 {
        return Vec::new();
    }
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    if file
        .take(MAX_MCP_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .is_err()
        || raw.len() > MAX_MCP_CONFIG_BYTES
    {
        return Vec::new();
    }
    serde_json::from_slice::<Vec<SavedMcpServer>>(&raw).unwrap_or_default()
}

fn save_mcp_servers_to(path: &std::path::Path, servers: &[SavedMcpServer]) -> Result<(), String> {
    use std::io::Write;
    let parent = path.parent().ok_or("Missing MCP config directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("MCP config must be a regular file".into()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    let old_refs = mcp_native_references(&load_mcp_servers_from(path));
    let mut transaction = NativeCredentialTransaction::default();
    let mut sanitized = servers.to_vec();
    for server in &mut sanitized {
        let mut config = server.to_config();
        let resolved_args = resolve_mcp_arguments(&config)?;
        for (index, value) in server.args.iter_mut().enumerate() {
            if value.is_empty() || value.starts_with("keyring:") {
                continue;
            }
            let binding = mcp_arg_binding(&config, index);
            let encoded = format!(
                "mcp-arg-v1:{}",
                base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
            );
            *value = transaction.store_bound(&binding, &encoded)?;
        }
        config.args = resolved_args;
        for (key, value) in &mut server.env {
            validate_mcp_env(key, value)?;
            if value.is_empty() {
                continue;
            }
            let binding = mcp_env_binding(&config, key);
            if value.starts_with("keyring:") {
                if !keyring_reference_parts(value).is_some_and(|(actual, _)| actual == binding) {
                    return Err(
                        "MCP credential belongs to another server or environment variable".into(),
                    );
                }
                continue;
            }
            if value == RETAINED_API_KEY {
                return Err("Unresolved MCP credential placeholder".into());
            }
            let encoded = format!(
                "mcp-v1:{}",
                base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
            );
            *value = transaction.store_bound(&binding, &encoded)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(&sanitized).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MCP_CONFIG_BYTES {
        return Err("MCP config exceeds size limit".into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    temp.write_all(&bytes).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.to_string())?;
    transaction.commit();
    if path == mcp_servers_path() {
        // Protect every reference still present in the committed document.
        // A failed keyring lookup must never make a live credential deletable.
        let active: std::collections::HashSet<String> = sanitized
            .iter()
            .flat_map(|server| server.args.iter().chain(server.env.values()))
            .filter(|value| keyring_reference_parts(value).is_some())
            .cloned()
            .collect();
        for reference in old_refs.difference(&active) {
            if remove_native_credential(reference).is_err() {
                eprintln!("Loors: obsolete MCP credential could not be removed");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_expansion_is_bounded_and_non_recursive() {
        assert_eq!(
            expand_env_vars_with("a${TOKEN}b", |_| Some("${OTHER}".into())).unwrap(),
            "a${OTHER}b"
        );
        assert!(expand_env_vars_with("${MISSING}", |_| None).is_err());
        assert!(expand_env_vars_with("${TOKEN", |_| None).is_err());
        assert!(expand_env_vars_with("${TOKEN}", |_| Some("x".repeat(4097))).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn config_rejects_symlinks_and_uses_private_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        save_mcp_servers_to(&path, &[]).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let link = dir.path().join("link.json");
        symlink(&path, &link).unwrap();
        assert!(save_mcp_servers_to(&link, &[]).is_err());
    }

    #[test]
    fn mcp_argument_binding_rejects_position_command_and_vector_changes() {
        let mut config = McpServerConfig {
            name: "test".into(),
            command: "npx".into(),
            args: vec!["a".into(), "b".into()],
            env: HashMap::new(),
            allowed_tools: vec![],
            ..Default::default()
        };
        let binding = mcp_arg_binding(&config, 0);
        assert_ne!(binding, mcp_arg_binding(&config, 1));
        config.command = "python".into();
        assert_ne!(binding, mcp_arg_binding(&config, 0));
        config.command = "npx".into();
        config.args.push("c".into());
        assert_ne!(binding, mcp_arg_binding(&config, 0));
        config.args = vec![format!("keyring:loors-v1:{binding}:{}", "a".repeat(32))];
        assert!(resolve_mcp_arguments(&config).is_err());
        config.args = vec![RETAINED_API_KEY.into()];
        assert!(resolve_mcp_arguments(&config).is_err());
    }

    #[test]
    fn mcp_binding_changes_with_command_arguments_and_environment_name() {
        let mut config = McpServerConfig {
            name: "test".into(),
            command: "npx".into(),
            args: vec!["server-a".into()],
            env: HashMap::new(),
            allowed_tools: vec![],
            ..Default::default()
        };
        let original = mcp_env_binding(&config, "TOKEN");
        assert_ne!(original, mcp_env_binding(&config, "OTHER"));
        config.args.push("server-b".into());
        assert_ne!(original, mcp_env_binding(&config, "TOKEN"));
        let reference = format!("keyring:loors-v1:{original}:{}", "a".repeat(32));
        assert!(resolve_mcp_env(&config, "TOKEN", &reference).is_err());
        assert!(resolve_mcp_env(&config, "TOKEN", RETAINED_API_KEY).is_err());
    }

    #[test]
    fn debug_output_does_not_expose_credentials() {
        let config = McpServerConfig {
            name: "test".into(),
            command: "secret-command".into(),
            args: vec!["secret-argument".into()],
            env: HashMap::from([("TOKEN".into(), "secret-token".into())]),
            allowed_tools: vec![],
            ..Default::default()
        };
        assert!(!format!("{config:?}").contains("secret-"));
    }

    #[test]
    fn saves_and_loads_mcp_servers() {
        let tmp = std::env::temp_dir().join(format!(
            "loors-mcp-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        ));
        let list = vec![SavedMcpServer {
            id: "mcp-1".into(),
            name: "filesystem".into(),
            enabled: true,
            command: "npx".into(),
            // Persistence test must not require a real OS keyring in CI.
            args: vec![],
            env: HashMap::new(),
            allowed_tools: vec![],
            url: String::new(),
            connection: String::new(),
            headers: HashMap::new(),
            allow_private_network: false,
        }];
        save_mcp_servers_to(&tmp, &list).unwrap();
        let loaded = load_mcp_servers_from(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "filesystem");
        assert!(loaded[0].enabled);
        let _ = std::fs::remove_file(&tmp);
    }
}
