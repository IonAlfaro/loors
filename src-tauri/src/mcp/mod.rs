use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("name", &self.name)
            .field("command", &"<redacted>")
            .field("args", &"<redacted>")
            .field("env", &"<redacted>")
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

pub struct McpSession {
    pub server_name: String,
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    configured_tools: Vec<String>,
    discovered_tools: std::collections::HashSet<String>,
}

impl McpSession {
    pub async fn connect(config: &McpServerConfig, workspace: &str) -> Result<Self, String> {
        if crate::tools::commands::isolated_tools_required() {
            return Err("MCP server launch disabled by isolated tools policy".into());
        }
        if config.command.trim().is_empty() {
            return Err(format!("MCP '{}' sin comando configurado.", config.name));
        }

        let mut cmd = Command::new(&config.command);
        // Do not expose application credentials to every configured server.
        cmd.env_clear();
        for key in ["PATH", "HOME", "USERPROFILE", "SystemRoot", "WINDIR",
            "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL", "APPDATA", "LOCALAPPDATA",
            "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "PATHEXT", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);
        cmd.args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        if !workspace.trim().is_empty() && workspace != "." {
            cmd.current_dir(workspace);
        }

        for (k, v) in &config.env {
            if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                return Err("Invalid MCP environment variable".into());
            }
            cmd.env(k, expand_env_vars(v));
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "No se pudo arrancar servidor MCP '{}': {e}",
                config.name
            )
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP stdin no disponible".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP stdout no disponible".to_string())?;

        let mut session = Self {
            server_name: sanitize_server_name(&config.name),
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            configured_tools: config.allowed_tools.clone(),
            discovered_tools: std::collections::HashSet::new(),
        };

        // MCP JSON-RPC 2.0 initialize handshake
        let _init_resp = session
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {
                        "name": "loors-studio",
                        "version": "0.1.0"
                    }
                }),
            )
            .await?;

        session
            .notify("notifications/initialized", json!({}))
            .await?;

        Ok(session)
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
        if tools_arr.len() > 512 { return Err("MCP tool count exceeds limit".into()); }
        for item in tools_arr {
            let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if name.is_empty() || name.len() > 128 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.') { continue; }
            if !self.configured_tools.is_empty() && !self.configured_tools.iter().any(|a| a == name) { continue; }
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
            if !self.discovered_tools.insert(name.to_owned()) { continue; }
            tools.push(McpToolInfo {
                name: name.to_string(),
                description,
                input_schema,
            });
        }
        Ok(tools)
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<String, String> {
        if !self.discovered_tools.contains(name) || (!self.configured_tools.is_empty() && !self.configured_tools.iter().any(|a| a == name)) {
            return Err("MCP tool is not authorized for this session".into());
        }
        if !arguments.is_object() { return Err("MCP arguments must be an object".into()); }
        let resp = self
            .request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments
                }),
            )
            .await?;

        if resp.get("isError").and_then(Value::as_bool) == Some(true) { return Err("MCP tool reported failure".into()); }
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
        let line = format!("{}\n", msg);
        if line.len() > 2 * 1024 * 1024 { return Err("MCP request exceeds size limit".into()); }
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await
        }).await;
        match result {
            Ok(Ok(())) => Ok(()),
            _ => {
                let _ = self._child.start_kill();
                Err("MCP write failed or timed out".into())
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send_message(json!({"jsonrpc":"2.0","method":method,"params":params})).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).ok_or("MCP request ID exhausted")?;
        self.send_message(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).await?;
        let read_fut = async {
            let mut raw = Vec::new();
            let mut total = 0usize;
            loop {
                let buf = self.stdout.fill_buf().await.map_err(|_| "MCP read failed")?;
                if buf.is_empty() { return Err("MCP stdout closed".into()); }
                let end = buf.iter().position(|&b| b == b'\n').map(|i| i + 1);
                let n = end.unwrap_or(buf.len());
                total = total.saturating_add(n);
                if n > (2usize * 1024 * 1024).saturating_sub(raw.len()) || total > 8 * 1024 * 1024 {
                    return Err("MCP response exceeds size limit".into());
                }
                raw.extend_from_slice(&buf[..n]);
                self.stdout.consume(n);
                if end.is_none() { continue; }
                let parsed = serde_json::from_slice::<Value>(&raw);
                raw.clear();
                let Ok(val) = parsed else { continue; };
                if val.get("jsonrpc").and_then(Value::as_str) != Some("2.0") { continue; }
                if val.get("id").and_then(Value::as_u64) == Some(id) {
                    if val.get("error").is_some() { return Err("MCP server returned an error".into()); }
                    return val.get("result").cloned().ok_or_else(|| "Missing MCP result".into());
                }
            }
        };
        match tokio::time::timeout(Duration::from_secs(20), read_fut).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => { let _ = self._child.start_kill(); Err(error) }
            Err(_) => { let _ = self._child.start_kill(); Err("MCP response timed out".into()) }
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

fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    let mut cursor = 0;
    while let Some(offset) = out[cursor..].find("${") {
        let start = cursor + offset;
        let Some(rel_end) = out[start + 2..].find('}') else {
            break;
        };
        let end = start + 2 + rel_end;
        let var_name = &out[start + 2..end];
        let val = std::env::var(var_name).unwrap_or_default();
        out.replace_range(start..=end, &val);
        cursor = start + val.len();
    }
    out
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
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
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
        }
    }
}

fn mcp_servers_path() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("mcp_servers.json")
}

pub fn load_saved_mcp_servers() -> Vec<SavedMcpServer> {
    load_mcp_servers_from(&mcp_servers_path())
}

pub fn save_mcp_servers(servers: &[SavedMcpServer]) -> Result<(), String> {
    save_mcp_servers_to(&mcp_servers_path(), servers)
}

const MAX_MCP_CONFIG_BYTES: usize = 1024 * 1024;

fn load_mcp_servers_from(path: &std::path::Path) -> Vec<SavedMcpServer> {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Vec::new(); };
    if !meta.is_file() || meta.len() > MAX_MCP_CONFIG_BYTES as u64 { return Vec::new(); }
    let Ok(file) = std::fs::File::open(path) else { return Vec::new(); };
    let mut raw = Vec::new();
    if file.take(MAX_MCP_CONFIG_BYTES as u64 + 1).read_to_end(&mut raw).is_err()
        || raw.len() > MAX_MCP_CONFIG_BYTES { return Vec::new(); }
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
    let bytes = serde_json::to_vec_pretty(servers).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MCP_CONFIG_BYTES { return Err("MCP config exceeds size limit".into()); }
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file().set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    temp.write_all(&bytes).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn config_rejects_symlinks_and_uses_private_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        save_mcp_servers_to(&path, &[]).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let link = dir.path().join("link.json");
        symlink(&path, &link).unwrap();
        assert!(save_mcp_servers_to(&link, &[]).is_err());
    }

    #[test]
    fn debug_output_does_not_expose_credentials() {
        let config = McpServerConfig {
            name: "test".into(), command: "secret-command".into(),
            args: vec!["secret-argument".into()],
            env: HashMap::from([("TOKEN".into(), "secret-token".into())]),
            allowed_tools: vec![],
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
            args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), ".".into()],
            env: HashMap::new(),
            allowed_tools: vec![],
        }];
        save_mcp_servers_to(&tmp, &list).unwrap();
        let loaded = load_mcp_servers_from(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "filesystem");
        assert!(loaded[0].enabled);
        let _ = std::fs::remove_file(&tmp);
    }
}
