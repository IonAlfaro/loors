//! The saved MCP servers and the checks on their commands, variables and addresses.

use super::*;
use crate::inference::cloud::{
    keyring_reference_parts, read_bound_native_credential, remove_native_credential,
    NativeCredentialTransaction, RETAINED_API_KEY,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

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

pub(super) fn default_true() -> bool {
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

pub(super) fn mcp_servers_path() -> std::path::PathBuf {
    crate::paths::loors_data_dir().join("mcp_servers.json")
}

pub(super) fn legacy_mcp_servers_path() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("mcp_servers.json")
}

pub(super) static MCP_CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn mcp_env_binding(config: &McpServerConfig, key: &str) -> String {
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
pub(super) fn mcp_arg_binding(config: &McpServerConfig, index: usize) -> String {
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

pub(super) fn resolve_mcp_arguments(config: &McpServerConfig) -> Result<Vec<String>, String> {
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

pub(super) fn validate_mcp_env(key: &str, value: &str) -> Result<(), String> {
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

pub(super) fn resolve_mcp_env(
    config: &McpServerConfig,
    key: &str,
    value: &str,
) -> Result<String, String> {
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

pub(super) fn mcp_native_references(
    servers: &[SavedMcpServer],
) -> std::collections::HashSet<String> {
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

pub(super) fn restore_mcp_public_config(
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

pub(super) const MAX_MCP_CONFIG_BYTES: usize = 1024 * 1024;

pub(super) fn load_mcp_servers_from(path: &std::path::Path) -> Vec<SavedMcpServer> {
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

pub(super) fn save_mcp_servers_to(
    path: &std::path::Path,
    servers: &[SavedMcpServer],
) -> Result<(), String> {
    use std::io::Write;
    let parent = path.parent().ok_or("Missing MCP config directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("MCP config must be a regular file".into()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    crate::safe_write::keep_if_damaged::<Vec<SavedMcpServer>>(path, MAX_MCP_CONFIG_BYTES as u64)
        .map_err(|e| format!("The damaged MCP configuration could not be kept: {e}"))?;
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
