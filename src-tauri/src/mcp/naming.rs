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

    pub(super) async fn spawn_stdio(
        config: &McpServerConfig,
        workspace: &str,
    ) -> Result<StdioTransport, String> {
        if config.command.trim().is_empty() {
            return Err(format!("MCP '{}' has no command configured.", config.name));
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
            .map_err(|e| format!("Could not start MCP server '{}': {e}", config.name))?;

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

    pub(super) async fn prepare_http(config: &McpServerConfig) -> Result<HttpTransport, String> {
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

    pub(super) async fn send_message(&mut self, msg: Value) -> Result<(), String> {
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

    pub(super) fn terminate(&mut self) {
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

    pub(super) async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if matches!(self.transport, Transport::Http(_)) {
            return self.http_exchange(msg, None).await.map(|_| ());
        }
        self.send_message(msg).await
    }

    pub(super) async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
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
    pub(super) async fn http_exchange(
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
    pub(super) fn answer_for(item: &Value, expected: u64) -> Result<Option<Value>, String> {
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
    pub(super) fn sse_event_end(buf: &[u8]) -> Option<(usize, usize)> {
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

pub(super) fn expand_env_vars(input: &str) -> Result<String, String> {
    expand_env_vars_with(input, |name| std::env::var(name).ok())
}

pub(super) fn expand_env_vars_with(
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
