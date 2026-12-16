//! Pairing a client with this server: `loors server enroll` prints a code that works once, for a
//! few minutes, and the client exchanges it for a token of its own that can be revoked.
//!
//! `enrollments.json` in the data directory keeps only SHA-256 hashes of codes and tokens.

use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    expires: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Enrolled {
    pub id: String,
    hash: String,
    pub role: String,
    pub created: u64,
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_vec_pretty(book).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn change<T>(path: &Path, edit: impl FnOnce(&mut Book) -> T) -> Result<T, String> {
    let _guard = LOCK.lock().map_err(|_| "enrollment lock unavailable")?;
    let mut book = load(path)?;
    book.codes.retain(|code| code.expires > now());
    let result = edit(&mut book);
    save(path, &book)?;
    Ok(result)
}

fn create_in(path: &Path, role: RpcAccess, minutes: u64) -> Result<String, String> {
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
            expires: now() + minutes.clamp(1, 60) * 60,
        })
    })?;
    Ok(code)
}

fn redeem_in(path: &Path, code: &str) -> Result<Option<(String, String)>, String> {
    let wanted = hash(&code.trim().to_ascii_uppercase().replace('-', ""));
    if !load(path)?.codes.iter().any(|c| c.hash == wanted) {
        return Ok(None);
    }
    let token = generate_random_token();
    change(path, |book| {
        let index = book.codes.iter().position(|c| c.hash == wanted)?;
        let code = book.codes.remove(index);
        book.tokens.push(Enrolled {
            id: format!("app-{}", &hash(&token)[..8]),
            hash: hash(&token),
            role: code.role.clone(),
            created: now(),
        });
        Some((token.clone(), code.role))
    })
}

/// A one-time code for a client that will have `role`.
pub fn create_code(role: RpcAccess, minutes: u64) -> Result<String, String> {
    create_in(&path(), role, minutes)
}

/// `(token, role)` when the code is one of ours and still good; it stops working at once.
pub(super) fn redeem(code: &str) -> Result<Option<(String, String)>, String> {
    redeem_in(&path(), code)
}

pub fn enrolled() -> Result<Vec<Enrolled>, String> {
    Ok(load(&path())?.tokens)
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
    let wanted = hash(candidate);
    let found = load(&path())
        .ok()?
        .tokens
        .into_iter()
        .find(|t| t.hash == wanted)?;
    let entry = TokenEntry {
        id: found.id,
        secret: candidate.to_string(),
        role: RpcAccess::parse(&found.role).ok()?,
    };
    // The same proxy-user and group rules as for a configured token.
    authenticate_request(req, &[entry], default_role)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_and_nothing_secret_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("enrollments.json");
        let code = create_in(&book, RpcAccess::Operator, 10).unwrap();
        assert!(redeem_in(&book, "WRONGCODE234").unwrap().is_none());
        let typed = format!("{}-{}", &code[..6], code[6..].to_lowercase());
        let (token, role) = redeem_in(&book, &typed).unwrap().unwrap();
        assert_eq!(role, "operator");
        assert!(redeem_in(&book, &code).unwrap().is_none());
        let written = fs::read_to_string(&book).unwrap();
        assert!(!written.contains(&token) && !written.contains(&code));
    }
}
