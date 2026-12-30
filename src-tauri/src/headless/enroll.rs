//! Pairing a client with this server: `loors server enroll` prints a code that works once, for a
//! few minutes, and the client exchanges it for a token of its own that can be revoked.
//!
//! `enrollments.json` in the data directory keeps only SHA-256 hashes of codes and tokens.
//! A token names its person and device and expires; when it was last used is kept apart, so
//! that noting a use never rewrites the file that decides who gets in.

use super::audit::{append_audit_event, AuditRecord};
use super::auth::{authenticate_request, AuthenticatedClient, TokenEntry};
use super::rpc::RpcAccess;
use crate::gateway::ParsedRequest;
use crate::random_token::generate_random_token;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

/// No 0/O or 1/I, so a code can be read aloud.
const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

#[derive(Default, Serialize, Deserialize)]
struct Book {
    #[serde(default)]
    codes: Vec<Code>,
    #[serde(default)]
    tokens: Vec<Enrolled>,
}

#[derive(Serialize, Deserialize)]
struct Code {
    hash: String,
    role: String,
    name: String,
    /// How long the token it gives will last.
    days: u64,
    expires: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Enrolled {
    pub id: String,
    hash: String,
    pub role: String,
    /// Who it was made for, as the administrator wrote it.
    pub name: String,
    /// What the device called itself: informative, not proof.
    pub device: String,
    pub created: u64,
    pub expires: u64,
    #[serde(skip)]
    pub last_used: Option<u64>,
}

/// The default life of a paired token.
pub const DEFAULT_DAYS: u64 = 90;
/// A use is noted at most this often.
const USE_GRANULARITY: u64 = 300;

/// Held across processes: `serve` and `loors server` change the same files.
fn lock(path: &Path) -> Result<fs::File, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(|e| format!("Cannot lock enrollments: {e}"))?;
    file.lock()
        .map_err(|e| format!("Cannot lock enrollments: {e}"))?;
    Ok(file)
}

fn used_path(path: &Path) -> PathBuf {
    path.with_file_name("enrollments-used.json")
}

fn last_used(path: &Path) -> HashMap<String, u64> {
    fs::read_to_string(used_path(path))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn note_use(path: &Path, id: &str) {
    let at = now();
    if last_used(path)
        .get(id)
        .is_some_and(|seen| at < seen + USE_GRANULARITY)
    {
        return;
    }
    let Ok(_guard) = lock(path) else { return };
    let mut used = last_used(path);
    used.insert(id.to_string(), at);
    if let Ok(raw) = serde_json::to_vec(&used) {
        let _ = crate::safe_write::replace_file(&used_path(path), &raw);
    }
}

/// A printable label of at most 64 characters, safe for logs and terminals.
fn label(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '(' | ')'))
        .take(64)
        .collect()
}

fn path() -> PathBuf {
    std::env::var_os("LOORS_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("loors")
        })
        .join("enrollments.json")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn hash(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn load(path: &Path) -> Result<Book, String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| format!("enrollments.json is not valid: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Book::default()),
        Err(e) => Err(format!("Cannot read enrollments.json: {e}")),
    }
}

fn save(path: &Path, book: &Book) -> Result<(), String> {
    let raw = serde_json::to_vec_pretty(book).map_err(|e| e.to_string())?;
    crate::safe_write::replace_private_file(path, &raw).map_err(|e| e.to_string())
}

fn change<T>(path: &Path, edit: impl FnOnce(&mut Book) -> T) -> Result<T, String> {
    let _guard = lock(path)?;
    let mut book = load(path)?;
    book.codes.retain(|code| code.expires > now());
    let result = edit(&mut book);
    save(path, &book)?;
    Ok(result)
}

fn create_in(
    path: &Path,
    role: RpcAccess,
    name: &str,
    minutes: u64,
    days: u64,
) -> Result<String, String> {
    let name = label(name);
    if name.is_empty() {
        return Err("Say who the code is for: --name \"Ana\"".into());
    }
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|e| format!("No randomness available: {e}"))?;
    let code: String = bytes
        .iter()
        .map(|b| ALPHABET[usize::from(b % 32)] as char)
        .collect();
    change(path, |book| {
        book.codes.push(Code {
            hash: hash(&code),
            role: role.as_str().to_string(),
            name,
            days: days.clamp(1, 365),
            expires: now() + minutes.clamp(1, 60) * 60,
        })
    })?;
    Ok(code)
}

/// A new access: the secret, its role and how the audit log will name it.
pub(super) struct Paired {
    pub token: String,
    pub role: String,
    pub who: String,
}

/// What the audit log and the publishing history show.
fn principal(t: &Enrolled) -> String {
    let device = if t.device.is_empty() {
        String::new()
    } else {
        format!("@{}", t.device)
    };
    format!("{}{device} ({})", t.name, t.id)
}

fn redeem_in(path: &Path, code: &str, device: &str) -> Result<Option<Paired>, String> {
    let wanted = hash(&code.trim().to_ascii_uppercase().replace('-', ""));
    if !load(path)?.codes.iter().any(|c| c.hash == wanted) {
        return Ok(None);
    }
    let token = generate_random_token();
    change(path, |book| {
        let index = book.codes.iter().position(|c| c.hash == wanted)?;
        let code = book.codes.remove(index);
        let entry = Enrolled {
            id: format!("app-{}", &hash(&token)[..8]),
            hash: hash(&token),
            role: code.role.clone(),
            name: code.name,
            device: label(device),
            created: now(),
            expires: now() + code.days * 86_400,
            last_used: None,
        };
        let paired = Paired {
            token: token.clone(),
            role: code.role,
            who: principal(&entry),
        };
        book.tokens.push(entry);
        Some(paired)
    })
}

/// A one-time code for `name`, whose client will have `role` for `days` days.
pub fn create_code(role: RpcAccess, name: &str, minutes: u64, days: u64) -> Result<String, String> {
    let code = create_in(&path(), role, name, minutes, days)?;
    append_audit_event(&AuditRecord {
        principal: &label(name),
        role: role.as_str(),
        peer: "local",
        method: "CLI",
        path: "server enroll",
        cmd: Some("pairing_code"),
        status: 200,
        duration_ms: 0,
        ok: true,
    });
    Ok(code)
}

/// `(token, role)` when the code is one of ours and still good; it stops working at once.
pub(super) fn redeem(code: &str, device: &str) -> Result<Option<Paired>, String> {
    redeem_in(&path(), code, device)
}

pub fn enrolled() -> Result<Vec<Enrolled>, String> {
    let path = path();
    let used = last_used(&path);
    let mut tokens = load(&path)?.tokens;
    for token in &mut tokens {
        token.last_used = used.get(&token.id).copied();
    }
    Ok(tokens)
}

pub fn revoke(id: &str) -> Result<bool, String> {
    change(&path(), |book| {
        let before = book.tokens.len();
        book.tokens.retain(|t| t.id != id);
        book.tokens.len() != before
    })
}

/// The client behind an enrolled token. Read from disk each time, so a revocation is immediate.
pub(super) fn authenticate(
    req: &ParsedRequest,
    default_role: RpcAccess,
) -> Option<AuthenticatedClient> {
    let header = req.headers.get("authorization")?;
    let candidate = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))?;
    let path = path();
    let found = valid_in(&path, candidate)?;
    note_use(&path, &found.id);
    let entry = TokenEntry {
        id: principal(&found),
        secret: candidate.to_string(),
        role: RpcAccess::parse(&found.role).ok()?,
    };
    // The same proxy-user and group rules as for a configured token.
    authenticate_request(req, &[entry], default_role)
}

/// The unexpired, unrevoked token this secret belongs to.
fn valid_in(path: &Path, secret: &str) -> Option<Enrolled> {
    let wanted = hash(secret);
    load(path)
        .ok()?
        .tokens
        .into_iter()
        .find(|t| t.hash == wanted && now() < t.expires)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_and_nothing_secret_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("enrollments.json");
        assert!(create_in(&book, RpcAccess::Operator, "  ", 10, 90).is_err());
        let code = create_in(&book, RpcAccess::Operator, "Ana", 10, 90).unwrap();
        assert!(redeem_in(&book, "WRONGCODE234", "pc").unwrap().is_none());
        let typed = format!("{}-{}", &code[..6], code[6..].to_lowercase());
        let new = redeem_in(&book, &typed, "laptop\u{1b}[2J")
            .unwrap()
            .unwrap();
        let (token, role) = (new.token, new.role);
        assert_eq!(role, "operator");
        assert!(redeem_in(&book, &code, "pc").unwrap().is_none());
        let paired = valid_in(&book, &token).unwrap();
        assert_eq!(
            (paired.name.as_str(), paired.device.as_str()),
            ("Ana", "laptop[2J")
        );
        note_use(&book, &paired.id);
        assert!(last_used(&book).contains_key(&paired.id));
        change(&book, |b| b.tokens[0].expires = now() - 1).unwrap();
        assert!(
            valid_in(&book, &token).is_none(),
            "an expired token stops working"
        );
        let written = fs::read_to_string(&book).unwrap();
        assert!(!written.contains(&token) && !written.contains(&code));
    }
}
