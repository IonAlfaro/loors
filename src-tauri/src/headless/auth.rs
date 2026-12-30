//! Access tokens of the server, their roles and the limit on failed attempts.

use super::rpc::RpcAccess;
use crate::gateway::ParsedRequest;
use crate::random_token::generate_random_token;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

pub(super) const AUTH_WINDOW: Duration = Duration::from_secs(60);
pub(super) const AUTH_FAILURE_LIMIT: u32 = 10;
pub(super) const AUTH_TRACKED_PEERS: usize = 4096;

#[derive(Default)]
pub(super) struct AuthFailures {
    pub(super) peers: HashMap<std::net::IpAddr, (std::time::Instant, u32)>,
}

impl AuthFailures {
    // Called only for invalid credentials, so legitimate clients are not locked out.
    pub(super) fn record(&mut self, peer: std::net::IpAddr, now: std::time::Instant) -> bool {
        self.peers
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < AUTH_WINDOW);
        if !self.peers.contains_key(&peer) && self.peers.len() >= AUTH_TRACKED_PEERS {
            return false;
        }
        let (_, count) = self.peers.entry(peer).or_insert((now, 0));
        if *count >= AUTH_FAILURE_LIMIT {
            return false;
        }
        *count += 1;
        true
    }

    /// Whether `peer` has used up its failures, without counting a new one.
    pub(super) fn exhausted(&mut self, peer: std::net::IpAddr, now: std::time::Instant) -> bool {
        self.peers
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < AUTH_WINDOW);
        match self.peers.get(&peer) {
            Some((_, count)) => *count >= AUTH_FAILURE_LIMIT,
            None => self.peers.len() >= AUTH_TRACKED_PEERS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenEntry {
    pub id: String,
    pub secret: String,
    pub role: RpcAccess,
}

#[derive(Debug, Clone)]
pub(super) struct AuthenticatedClient {
    pub(super) principal: String,
    pub(super) role: RpcAccess,
}

pub fn validate_token(token: &str) -> bool {
    token.len() >= 32 && token.bytes().all(|b| b.is_ascii_graphic())
}

pub(super) fn expand_token_env(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(var) = trimmed.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!(
                "Invalid token environment variable reference '{trimmed}'"
            ));
        }
        let val = std::env::var(var).map_err(|_| {
            format!("Environment variable '{var}' referenced in tokens file is not set")
        })?;
        return Ok(val.trim().to_string());
    }
    Ok(trimmed.to_string())
}

/// Loads multi-token RBAC entries from a JSON file (`[{"id","token","role"}]` or `{"tokens":[...]}`).
pub fn load_tokens_file(path: &Path) -> Result<Vec<TokenEntry>, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to inspect tokens file '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Tokens file '{}' must be a regular non-symlink file",
            path.display()
        ));
    }
    if meta.len() > 1024 * 1024 {
        return Err(format!(
            "Tokens file '{}' exceeds 1 MiB limit",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o077) != 0 {
            log::warn!(
                "Tokens file '{}' is readable by group/others; recommend `chmod 600`",
                path.display()
            );
        }
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read tokens file '{}': {e}", path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in tokens file '{}': {e}", path.display()))?;
    let items = if let Some(arr) = parsed.as_array() {
        arr
    } else if let Some(arr) = parsed.get("tokens").and_then(Value::as_array) {
        arr
    } else {
        return Err("Tokens file must be a JSON array or an object with a 'tokens' array".into());
    };
    if items.is_empty() {
        return Err("Tokens file must contain at least one token entry".into());
    }

    let mut seen_ids = HashSet::new();
    let mut seen_secrets = HashSet::new();
    let mut entries = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("Token entry #{idx} must be a JSON object"));
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("Token entry #{idx} is missing a non-empty 'id'"))?;
        if id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'))
        {
            return Err(format!("Token entry '{id}' contains invalid characters"));
        }
        if !seen_ids.insert(id.to_string()) {
            return Err(format!("Duplicate token id '{id}' in tokens file"));
        }
        let raw_secret = obj
            .get("token")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("Token entry '{id}' is missing 'token'"))?;
        let secret = expand_token_env(raw_secret)?;
        if !seen_secrets.insert(secret.clone()) {
            return Err(format!("Token '{id}' shares a secret with another entry"));
        }
        if !validate_token(&secret) {
            return Err(format!(
                "Token '{id}' must be at least 32 printable ASCII characters"
            ));
        }
        let role_raw = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("readonly");
        let role = RpcAccess::parse(role_raw).map_err(|e| format!("Token '{id}': {e}"))?;
        entries.push(TokenEntry {
            id: id.to_string(),
            secret,
            role,
        });
    }
    Ok(entries)
}

pub fn generate_secure_token() -> String {
    generate_random_token()
}

pub fn is_auth_required() -> bool {
    !std::env::var("LOORS_HEADLESS_AUTH_REQUIRED")
        .map(|v| v.eq_ignore_ascii_case("false") || v == "0")
        .unwrap_or(false)
}

pub(super) fn constant_time_token_eq(expected: &str, candidate: &str) -> bool {
    use hmac::{Hmac, Mac};
    let Ok(mut expected_mac) = Hmac::<sha2::Sha256>::new_from_slice(expected.as_bytes()) else {
        return false;
    };
    expected_mac.update(b"loors-headless-auth-v1");
    let Ok(mut candidate_mac) = Hmac::<sha2::Sha256>::new_from_slice(candidate.as_bytes()) else {
        return false;
    };
    candidate_mac.update(b"loors-headless-auth-v1");
    expected_mac
        .verify_slice(&candidate_mac.finalize().into_bytes())
        .is_ok()
}

/// Maps the groups an authenticating reverse proxy reports for the signed-in user to a role.
///
/// `LOORS_TRUSTED_PROXY_GROUPS_HEADER` names the header that carries the groups (comma or
/// semicolon separated, e.g. `X-Forwarded-Groups`) and `LOORS_GROUP_ROLES` maps group names to
/// roles: `loors-ops=execute,loors-admins=full`. A user gets the highest role of their groups, but
/// never more than the Bearer token the proxy authenticates with. With the header configured, a
/// request without it, or with no known group, is read-only. Only use this behind a proxy that
/// removes the header from incoming requests and holds the only Bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRoleMap {
    pub(super) header: String,
    pub(super) roles: Vec<(String, RpcAccess)>,
}

impl GroupRoleMap {
    pub fn parse(header: &str, mapping: &str) -> Result<Option<Self>, String> {
        let header = header.trim().to_ascii_lowercase();
        if header.is_empty() {
            return Ok(None);
        }
        let mut roles = Vec::new();
        for pair in mapping.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (group, role) = pair.split_once('=').ok_or_else(|| {
                format!("Invalid LOORS_GROUP_ROLES entry '{pair}' (expected group=role)")
            })?;
            let group = group.trim();
            if group.is_empty() {
                return Err(format!(
                    "Invalid LOORS_GROUP_ROLES entry '{pair}': empty group name"
                ));
            }
            roles.push((group.to_string(), RpcAccess::parse(role)?));
        }
        if roles.is_empty() {
            return Err(
                "LOORS_TRUSTED_PROXY_GROUPS_HEADER needs LOORS_GROUP_ROLES (group=role,...)".into(),
            );
        }
        Ok(Some(Self { header, roles }))
    }

    pub fn from_env() -> Result<Option<Self>, String> {
        Self::parse(
            &std::env::var("LOORS_TRUSTED_PROXY_GROUPS_HEADER").unwrap_or_default(),
            &std::env::var("LOORS_GROUP_ROLES").unwrap_or_default(),
        )
    }

    /// Highest role granted by the groups in `header_value`; read-only when none matches.
    pub fn role_for(&self, header_value: Option<&str>) -> RpcAccess {
        let mut best = RpcAccess::ReadOnly;
        for group in header_value
            .unwrap_or("")
            .split([',', ';'])
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            for (name, role) in &self.roles {
                if name.eq_ignore_ascii_case(group) && role.rank() > best.rank() {
                    best = *role;
                }
            }
        }
        best
    }
}

pub(super) fn sanitize_proxy_user(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.chars().take(128).collect())
}

pub(super) fn authenticate_request(
    req: &ParsedRequest,
    tokens: &[TokenEntry],
    default_role: RpcAccess,
) -> Option<AuthenticatedClient> {
    if tokens.is_empty() {
        return Some(AuthenticatedClient {
            principal: "local".to_string(),
            role: default_role,
        });
    }
    let candidate = req.headers.get("authorization").and_then(|auth| {
        auth.strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    })?;
    // Always evaluate all configured tokens to avoid leaking match index via timing.
    let mut matched: Option<&TokenEntry> = None;
    for entry in tokens {
        if constant_time_token_eq(&entry.secret, candidate) {
            matched = Some(entry);
        }
    }
    let entry = matched?;
    let mut principal = entry.id.clone();
    if let Some(proxy_user) = std::env::var("LOORS_TRUSTED_PROXY_USER_HEADER")
        .ok()
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|key| !key.is_empty())
        .and_then(|key| req.headers.get(&key))
        .and_then(|raw| sanitize_proxy_user(raw))
    {
        principal = format!("{}({})", entry.id, proxy_user);
    }
    let mut role = entry.role;
    if let Ok(Some(map)) = GroupRoleMap::from_env() {
        role = role.cap(map.role_for(req.headers.get(&map.header).map(String::as_str)));
    }
    Some(AuthenticatedClient { principal, role })
}

#[cfg(test)]
#[test]
fn a_peer_that_used_up_its_failures_is_refused_without_another_try() {
    let mut failures = AuthFailures::default();
    let peer: std::net::IpAddr = "10.0.0.7".parse().unwrap();
    let now = std::time::Instant::now();
    assert!(!failures.exhausted(peer, now));
    for _ in 0..AUTH_FAILURE_LIMIT {
        assert!(failures.record(peer, now));
    }
    assert!(failures.exhausted(peer, now));
    assert!(!failures.exhausted("10.0.0.8".parse().unwrap(), now));
    assert!(!failures.exhausted(peer, now + AUTH_WINDOW));
}
