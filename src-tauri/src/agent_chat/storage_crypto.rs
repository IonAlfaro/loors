//! Authenticated session payload framing. Key custody is deliberately separate.
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

pub(super) const MAGIC: &[u8] = b"LOORS-SESSION-AEAD-V1\0";
const NONCE_BYTES: usize = 12;
const MAX_PAYLOAD: usize = super::MAX_SESSION_BYTES;

fn associated_data(binding: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.extend_from_slice(binding.as_bytes());
    aad
}

pub(super) fn seal(key: &[u8; 32], binding: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if plaintext.len() > MAX_PAYLOAD { return Err("Session exceeds size limit".into()); }
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, key)
        .map_err(|_| "Invalid session encryption key")?);
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot generate encryption nonce")?;
    let mut payload = plaintext.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce),
        Aad::from(associated_data(binding)), &mut payload)
        .map_err(|_| "Session encryption failed")?;
    let mut framed = MAGIC.to_vec();
    framed.extend_from_slice(&nonce);
    framed.extend_from_slice(&payload);
    Ok(framed)
}

pub(super) fn open(key: &[u8; 32], binding: &str, framed: &[u8]) -> Result<Vec<u8>, String> {
    let body = framed.strip_prefix(MAGIC).ok_or("Unknown encrypted session format")?;
    if body.len() < NONCE_BYTES + aead::AES_256_GCM.tag_len()
        || body.len() > NONCE_BYTES + MAX_PAYLOAD + aead::AES_256_GCM.tag_len() {
        return Err("Invalid encrypted session size".into());
    }
    let nonce = Nonce::try_assume_unique_for_key(&body[..NONCE_BYTES])
        .map_err(|_| "Invalid session nonce")?;
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, key)
        .map_err(|_| "Invalid session encryption key")?);
    let mut payload = body[NONCE_BYTES..].to_vec();
    let plaintext = key.open_in_place(nonce, Aad::from(associated_data(binding)), &mut payload)
        .map_err(|_| "Session authentication failed")?;
    Ok(plaintext.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authenticated_roundtrip_and_binding() {
        let key = [7; 32];
        let data = b"private conversation";
        let encrypted = seal(&key, "session-a", data).unwrap();
        assert_eq!(open(&key, "session-a", &encrypted).unwrap(), data);
        assert_ne!(encrypted, seal(&key, "session-a", data).unwrap());
        assert!(open(&key, "session-b", &encrypted).is_err());
        assert!(open(&[8; 32], "session-a", &encrypted).is_err());
        let mut damaged = encrypted;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(open(&key, "session-a", &damaged).is_err());
        assert!(open(&key, "session-a", &damaged[..MAGIC.len()]).is_err());
    }
}

#[cfg(target_os = "macos")]
pub(super) fn macos_key(dir: &std::path::Path, create: bool) -> Result<[u8; 32], String> {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::io::Read;
    const SERVICE: &str = "dev.loors.studio.sessions.v1";
    const ACCOUNT: &str = "aes-256-gcm";
    // Serialize first-use key creation across cooperating processes.
    let _lock = super::lock_session_storage(dir, "_session_crypto_key")?;
    match get_generic_password(SERVICE, ACCOUNT) {
        Ok(bytes) => return bytes.try_into().map_err(|_| "Invalid Keychain session key".into()),
        Err(error) if error.code() == -25300 && create => {},
        Err(_) => return Err("Session encryption key unavailable in macOS Keychain".into()),
    }
    // Never generate a replacement key while encrypted histories exist.
    for entry in std::fs::read_dir(dir).map_err(|_| "Cannot inspect session storage")? {
        let path = entry.map_err(|_| "Cannot inspect session storage entry")?.path();
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("json" | "backup")) {
            continue;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let mut file = super::open_session_storage_file(&path, options)?;
        let mut prefix = Vec::new();
        file.by_ref().take(MAGIC.len() as u64).read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect existing session encryption")?;
        if prefix == MAGIC {
            return Err("Existing encrypted sessions require their original Keychain key".into());
        }
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| "Cannot generate session encryption key")?;
    set_generic_password(SERVICE, ACCOUNT, &key)
        .map_err(|_| "Cannot store session encryption key in macOS Keychain")?;
    let stored = get_generic_password(SERVICE, ACCOUNT)
        .map_err(|_| "Cannot verify Keychain session key")?;
    if stored.as_slice() != key.as_slice() {
        return Err("Keychain session key verification failed".into());
    }
    Ok(key)
}

#[cfg(target_os = "linux")]
fn linux_secret_operation(account: &str, secret: Option<String>, remove: bool) -> Result<String, String> {
    linux_secret_operation_for("session-encryption-v1", account, secret, remove)
}

#[cfg(target_os = "linux")]
fn linux_secret_operation_for(purpose: &'static str, account: &str, secret: Option<String>, remove: bool) -> Result<String, String> {
    let binary = ["/usr/bin/secret-tool", "/bin/secret-tool", "/run/current-system/sw/bin/secret-tool"]
        .into_iter().find(|p| std::path::Path::new(p).is_file())
        .ok_or("Linux session encryption requires a running Secret Service and libsecret")?;
    let account = account.to_owned();
    std::thread::Builder::new().name("loors-session-key".into()).spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|_| "Cannot initialize session key worker")?;
        runtime.block_on(async move {
            let mut cmd = tokio::process::Command::new(binary);
            cmd.env_clear();
            for name in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "HOME", "LANG", "DISPLAY", "WAYLAND_DISPLAY"] {
                if let Some(value) = std::env::var_os(name) { cmd.env(name, value); }
            }
            if remove { cmd.arg("clear"); }
            else if secret.is_some() { cmd.args(["store", "--label=Loors session encryption"]); }
            else { cmd.arg("lookup"); }
            cmd.args(["application", "loors", "purpose", purpose, "key-id", &account]);
            let output = crate::tools::commands::bounded_output_with_input(&mut cmd, 10, secret.as_deref().map(str::as_bytes)).await
                .map_err(|_| "Secret Service unavailable or timed out")?;
            if !output.status.success() { return Err("Secret Service rejected session key operation"); }
            if remove || secret.is_some() { return Ok(String::new()); }
            let value = String::from_utf8(output.stdout).map_err(|_| "Invalid session key encoding")?;
            Ok(value.trim_end_matches(['\r', '\n']).to_owned())
        }).map_err(str::to_owned)
    }).map_err(|_| "Cannot start session key worker".to_string())?
        .join().map_err(|_| "Session key worker failed".to_string())?
}

#[cfg(target_os = "linux")]
pub(super) fn linux_key(dir: &std::path::Path, create: bool) -> Result<[u8; 32], String> {
    use std::io::{Read, Write};
    let _lock = super::lock_session_storage(dir, "_session_crypto_key")?;
    let reference = dir.join("session-key.ref");
    match std::fs::symlink_metadata(&reference) {
        Ok(_) => {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            let file = super::open_session_storage_file(&reference, options)?;
            let mut account = String::new();
            file.take(33).read_to_string(&mut account).map_err(|_| "Invalid session key reference")?;
            if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Invalid session key reference".into());
            }
            let value = linux_secret_operation(&account, None, false)?;
            return hex::decode(value).map_err(|_| "Invalid session key encoding")?
                .try_into().map_err(|_| "Invalid session key size".into());
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {},
        Err(_) => return Err("Session encryption key reference unavailable".into()),
    }
    // A missing reference must never silently replace an existing key.
    for entry in std::fs::read_dir(dir).map_err(|_| "Cannot inspect session storage")? {
        let path = entry.map_err(|_| "Cannot inspect session storage entry")?.path();
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("json" | "backup")) { continue; }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let file = super::open_session_storage_file(&path, options)?;
        let mut prefix = Vec::new();
        file.take(MAGIC.len() as u64).read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect existing session encryption")?;
        if prefix == MAGIC { return Err("Existing encrypted sessions require their original key reference".into()); }
    }
    let mut id = [0u8; 16];
    let mut key = [0u8; 32];
    getrandom::fill(&mut id).map_err(|_| "Cannot generate key identifier")?;
    getrandom::fill(&mut key).map_err(|_| "Cannot generate session key")?;
    let account = hex::encode(id);
    let encoded = hex::encode(key);
    // Prepare the reference before touching the native store. If installation
    // fails, remove only this newly generated credential, never an old key.
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create session key reference")?;
    tmp.write_all(account.as_bytes()).and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Cannot persist session key reference")?;
    let install = (|| -> Result<(), String> {
        linux_secret_operation(&account, Some(encoded.clone()), false)?;
        if linux_secret_operation(&account, None, false)? != encoded {
            return Err("Secret Service session key verification failed".into());
        }
        tmp.persist_noclobber(&reference).map_err(|_| "Cannot install session key reference")?;
        Ok(())
    })();
    if let Err(error) = install {
        // If a reference may already exist, preserve the key rather than
        // risk making an installed reference unusable.
        if matches!(std::fs::symlink_metadata(&reference),
            Err(ref e) if e.kind() == std::io::ErrorKind::NotFound) {
            if linux_secret_operation(&account, None, true).is_err() {
                return Err(format!("{error}; cleanup of new credential could not be confirmed"));
            }
        }
        return Err(error);
    }
    // After publication never remove the key, even if directory sync fails.
    super::sync_session_directory(dir)?;
    Ok(key)
}

#[cfg(any(test, windows, target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RevisionAnchor {
    pub revision: u64,
    pub digest: [u8; 32],
}

#[cfg(any(test, windows, target_os = "macos", target_os = "linux"))]
impl RevisionAnchor {
    // Reserve the maximum revision for a permanent deletion marker.
    pub fn deleted() -> Self {
        Self { revision: u64::MAX, digest: [0; 32] }
    }

    pub fn is_deleted(&self) -> bool {
        self.revision == u64::MAX
    }

    fn validate_successor(&self, next: &Self) -> Result<(), String> {
        if next.is_deleted() {
            if next != &Self::deleted() { return Err("Invalid deletion marker".into()); }
            return Ok(());
        }
        self.validate(next.revision, &next.digest, true)
    }

    pub fn encode(&self) -> [u8; 40] {
        let mut bytes = [0; 40];
        bytes[..8].copy_from_slice(&self.revision.to_be_bytes());
        bytes[8..].copy_from_slice(&self.digest);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() != 40 { return Err("Invalid native session revision anchor".into()); }
        let revision = u64::from_be_bytes(bytes[..8].try_into().map_err(|_| "Invalid revision")?);
        let digest = bytes[8..].try_into().map_err(|_| "Invalid session digest")?;
        let anchor = Self { revision, digest };
        if anchor.is_deleted() && anchor != Self::deleted() {
            return Err("Invalid native session deletion marker".into());
        }
        Ok(anchor)
    }

    pub fn validate(&self, revision: u64, digest: &[u8; 32], authenticated: bool) -> Result<(), String> {
        if self.is_deleted() {
            return Err("Session was permanently deleted".into());
        }
        if revision == u64::MAX { return Err("Reserved session revision".into()); }
        if !authenticated {
            return Err("Unencrypted replacement of an anchored session rejected".into());
        }
        if revision < self.revision || (revision == self.revision && digest != &self.digest) {
            return Err("Session does not match its native revision anchor; explicit recovery required".into());
        }
        // A newer authenticated file is legitimate if publication succeeded
        // before the native anchor update. Never advance an anchor on a read.
        Ok(())
    }
}

#[cfg(target_os = "macos")]
const ANCHOR_SERVICE: &str = "dev.loors.studio.session-revisions.v1";

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn anchor_account(path: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()))
}

#[cfg(target_os = "macos")]
pub(super) fn read_anchor(path: &std::path::Path) -> Result<Option<RevisionAnchor>, String> {
    use security_framework::passwords::get_generic_password;
    match get_generic_password(ANCHOR_SERVICE, &anchor_account(path)) {
        Ok(bytes) => RevisionAnchor::decode(&bytes).map(Some),
        Err(error) if error.code() == -25300 => Ok(None),
        Err(_) => Err("Native session revision anchor unavailable".into()),
    }
}

#[cfg(target_os = "macos")]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    use security_framework::passwords::set_generic_password;
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    set_generic_password(ANCHOR_SERVICE, &anchor_account(path), &anchor.encode())
        .map_err(|_| "Cannot persist native session revision anchor")?;
    if read_anchor(path)?.as_ref() != Some(anchor) {
        return Err("Cannot verify native session revision anchor".into());
    }
    Ok(())
}

#[cfg(test)]
mod anchor_tests {
    use super::*;
    #[test]
    fn deletion_marker_cannot_be_replaced_by_a_live_revision() {
        let live = RevisionAnchor { revision: 5, digest: [9; 32] };
        let deleted = RevisionAnchor::deleted();
        assert_eq!(RevisionAnchor::decode(&deleted.encode()).unwrap(), deleted);
        assert!(live.validate_successor(&deleted).is_ok());
        assert!(deleted.validate_successor(&deleted).is_ok());
        assert!(deleted.validate_successor(&live).is_err());
        assert!(deleted.validate(6, &[8; 32], true).is_err());
        assert!(RevisionAnchor::decode(&[255; 40]).is_err());
    }

    #[test]
    fn native_anchor_detects_rollback_and_same_revision_replacement() {
        let anchor = RevisionAnchor { revision: 5, digest: [9; 32] };
        assert_eq!(RevisionAnchor::decode(&anchor.encode()).unwrap(), anchor);
        assert!(RevisionAnchor::decode(&[0; 39]).is_err());
        assert!(anchor.validate(4, &[9; 32], true).is_err());
        assert!(anchor.validate(5, &[8; 32], true).is_err());
        assert!(anchor.validate(5, &[9; 32], true).is_ok());
        assert!(anchor.validate(6, &[8; 32], true).is_ok());
        assert!(anchor.validate(6, &[8; 32], false).is_err());
    }
}

#[cfg(windows)]
fn windows_anchor_target(path: &std::path::Path) -> Vec<u16> {
    format!("Loors/session-revisions/v1/{}", anchor_account(path))
        .encode_utf16().chain(Some(0)).collect()
}

#[cfg(windows)]
pub(super) fn read_anchor(path: &std::path::Path) -> Result<Option<RevisionAnchor>, String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{CredReadW, CredFree, CREDENTIALW, CRED_TYPE_GENERIC};
    let target = windows_anchor_target(path);
    let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } == 0 {
        return if unsafe { GetLastError() } == ERROR_NOT_FOUND { Ok(None) }
            else { Err("Native session revision anchor unavailable".into()) };
    }
    if raw.is_null() { return Err("Invalid native session revision anchor".into()); }
    struct Guard(*mut CREDENTIALW);
    impl Drop for Guard {
        fn drop(&mut self) { unsafe { CredFree(self.0.cast()) }; }
    }
    let guard = Guard(raw);
    let credential = unsafe { &*guard.0 };
    if credential.Type != CRED_TYPE_GENERIC || credential.CredentialBlobSize != 40
        || credential.CredentialBlob.is_null() {
        return Err("Invalid native session revision anchor".into());
    }
    RevisionAnchor::decode(unsafe {
        std::slice::from_raw_parts(credential.CredentialBlob, 40)
    }).map(Some)
}

#[cfg(windows)]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredWriteW, CREDENTIALW, CRED_TYPE_GENERIC, CRED_PERSIST_LOCAL_MACHINE};
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    let mut target = windows_anchor_target(path);
    let mut username: Vec<u16> = "Loors".encode_utf16().chain(Some(0)).collect();
    let mut blob = anchor.encode();
    let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
    credential.Type = CRED_TYPE_GENERIC;
    credential.TargetName = target.as_mut_ptr();
    credential.UserName = username.as_mut_ptr();
    credential.CredentialBlobSize = blob.len() as u32;
    credential.CredentialBlob = blob.as_mut_ptr();
    credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err("Cannot persist native session revision anchor".into());
    }
    if read_anchor(path)?.as_ref() != Some(anchor) {
        return Err("Cannot verify native session revision anchor".into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const LINUX_ANCHOR_PURPOSE: &str = "session-revisions-v1";

// secret-tool alone does not distinguish an absent item from every failure.
// SearchItems returns both locked and unlocked matches; only an explicit
// successful empty result authorizes treating an anchor as absent.
#[cfg(target_os = "linux")]
fn linux_anchor_exists(account: &str) -> Result<bool, String> {
    use std::{collections::HashMap, time::Duration};
    let connection = dbus::blocking::Connection::new_session()
        .map_err(|_| "Cannot connect to session Secret Service")?;
    let proxy = connection.with_proxy("org.freedesktop.secrets", "/org/freedesktop/secrets", Duration::from_secs(5));
    let attributes = HashMap::from([
        ("application", "loors"),
        ("purpose", LINUX_ANCHOR_PURPOSE),
        ("key-id", account),
    ]);
    let (unlocked, locked): (Vec<dbus::Path<'static>>, Vec<dbus::Path<'static>>) =
        proxy.method_call("org.freedesktop.Secret.Service", "SearchItems", (attributes,))
            .map_err(|_| "Cannot determine whether a native revision anchor exists")?;
    match unlocked.len().saturating_add(locked.len()) {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("Ambiguous native session revision anchors".into()),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn read_anchor(path: &std::path::Path) -> Result<Option<RevisionAnchor>, String> {
    let account = anchor_account(path);
    if !linux_anchor_exists(&account)? { return Ok(None); }
    let encoded = linux_secret_operation_for(LINUX_ANCHOR_PURPOSE, &account, None, false)?;
    if encoded.len() != 80 { return Err("Invalid native revision anchor encoding".into()); }
    let bytes = hex::decode(encoded).map_err(|_| "Invalid native revision anchor encoding")?;
    RevisionAnchor::decode(&bytes).map(Some)
}

#[cfg(target_os = "linux")]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    let account = anchor_account(path);
    linux_secret_operation_for(LINUX_ANCHOR_PURPOSE, &account, Some(hex::encode(anchor.encode())), false)?;
    if read_anchor(path)?.as_ref() != Some(anchor) {
        return Err("Cannot verify native session revision anchor".into());
    }
    Ok(())
}
