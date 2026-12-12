//! Authenticated session payload framing. Key custody is deliberately separate.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) const MAGIC: &[u8] = b"LOORS-SESSION-AEAD-V1\0";
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
const NONCE_BYTES: usize = 12;
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
const MAX_PAYLOAD: usize = super::MAX_SESSION_BYTES;

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn associated_data(binding: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.extend_from_slice(binding.as_bytes());
    aad
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) fn seal(key: &[u8; 32], binding: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if plaintext.len() > MAX_PAYLOAD {
        return Err("Session exceeds size limit".into());
    }
    let key = LessSafeKey::new(
        UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| "Invalid session encryption key")?,
    );
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot generate encryption nonce")?;
    let mut payload = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(associated_data(binding)),
        &mut payload,
    )
    .map_err(|_| "Session encryption failed")?;
    let mut framed = MAGIC.to_vec();
    framed.extend_from_slice(&nonce);
    framed.extend_from_slice(&payload);
    Ok(framed)
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) fn open(key: &[u8; 32], binding: &str, framed: &[u8]) -> Result<Vec<u8>, String> {
    let body = framed
        .strip_prefix(MAGIC)
        .ok_or("Unknown encrypted session format")?;
    if body.len() < NONCE_BYTES + aead::AES_256_GCM.tag_len()
        || body.len() > NONCE_BYTES + MAX_PAYLOAD + aead::AES_256_GCM.tag_len()
    {
        return Err("Invalid encrypted session size".into());
    }
    let nonce = Nonce::try_assume_unique_for_key(&body[..NONCE_BYTES])
        .map_err(|_| "Invalid session nonce")?;
    let key = LessSafeKey::new(
        UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| "Invalid session encryption key")?,
    );
    let mut payload = body[NONCE_BYTES..].to_vec();
    let plaintext = key
        .open_in_place(nonce, Aad::from(associated_data(binding)), &mut payload)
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
    use crate::native_credentials::macos;
    use std::io::Read;
    const SERVICE: &str = "dev.loors.studio.sessions.v1";
    const ACCOUNT: &str = "aes-256-gcm";
    // Serialize first-use key creation across cooperating processes.
    let _lock = super::lock_session_storage(dir, "_session_crypto_key")?;
    match macos::read(SERVICE, ACCOUNT)? {
        Some(bytes) => {
            return bytes
                .try_into()
                .map_err(|_| "Invalid Keychain session key".into())
        }
        None if create => {}
        None => return Err("Session encryption key unavailable in macOS Keychain".into()),
    }
    // Never generate a replacement key while encrypted histories exist.
    for entry in std::fs::read_dir(dir).map_err(|_| "Cannot inspect session storage")? {
        let path = entry
            .map_err(|_| "Cannot inspect session storage entry")?
            .path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("json" | "backup")
        ) {
            continue;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let mut file = super::open_session_storage_file(&path, options)?;
        let mut prefix = Vec::new();
        file.by_ref()
            .take(MAGIC.len() as u64)
            .read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect existing session encryption")?;
        if prefix == MAGIC {
            return Err("Existing encrypted sessions require their original Keychain key".into());
        }
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| "Cannot generate session encryption key")?;
    macos::write(SERVICE, ACCOUNT, &key)?;
    let stored = macos::read(SERVICE, ACCOUNT)?.ok_or("Cannot verify Keychain session key")?;
    if stored.as_slice() != key.as_slice() {
        return Err("Keychain session key verification failed".into());
    }
    Ok(key)
}

#[cfg(target_os = "linux")]
fn linux_secret_operation(
    account: &str,
    secret: Option<String>,
    remove: bool,
) -> Result<String, String> {
    linux_secret_operation_for("session-encryption-v1", account, secret, remove)
}

#[cfg(target_os = "linux")]
fn linux_secret_operation_for(
    purpose: &'static str,
    account: &str,
    secret: Option<String>,
    remove: bool,
) -> Result<String, String> {
    crate::linux_secret::operate(
        crate::linux_secret::CredentialScope::Session,
        purpose,
        account,
        secret.as_deref(),
        remove,
    )
}

// Without a Secret Service (servers, minimal desktops, CI), the session key is
// stored in this file, readable only by the user, like many CLI tools store
// their credentials. Revision anchors are skipped in that mode: anchors kept
// next to the files they protect would not detect a rollback.
#[cfg(target_os = "linux")]
const LINUX_LOCAL_KEY: &str = "session-key.local";

#[cfg(target_os = "linux")]
const LINUX_KEY_REFERENCE: &str = "session-key.ref";

/// Whether a Secret Service provider is running or can be activated on the
/// session bus and libsecret is installed.
#[cfg(target_os = "linux")]
fn linux_secret_service_available() -> bool {
    use std::time::Duration;
    if !crate::linux_secret::library_available() {
        return false;
    }
    let Ok(connection) = dbus::blocking::Connection::new_session() else {
        return false;
    };
    let proxy = connection.with_proxy(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        Duration::from_secs(2),
    );
    let owned: Result<(bool,), dbus::Error> = proxy.method_call(
        "org.freedesktop.DBus",
        "NameHasOwner",
        ("org.freedesktop.secrets",),
    );
    if matches!(owned, Ok((true,))) {
        return true;
    }
    let activatable: Result<(Vec<String>,), dbus::Error> =
        proxy.method_call("org.freedesktop.DBus", "ListActivatableNames", ());
    activatable.is_ok_and(|(names,)| names.iter().any(|name| name == "org.freedesktop.secrets"))
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn linux_secret_service_available_for_tests() -> bool {
    linux_secret_service_available()
}

/// Native anchors are used when the storage already uses the keyring, or when
/// no key exists yet and a keyring is available. An installation that uses
/// the keyring never silently downgrades to the file backend.
#[cfg(target_os = "linux")]
fn linux_native_anchors(session_path: &std::path::Path) -> bool {
    let Some(dir) = session_path.parent() else {
        return true;
    };
    if std::fs::symlink_metadata(dir.join(LINUX_KEY_REFERENCE)).is_ok() {
        return true;
    }
    if std::fs::symlink_metadata(dir.join(LINUX_LOCAL_KEY)).is_ok() {
        return false;
    }
    linux_secret_service_available()
}

#[cfg(target_os = "linux")]
fn read_linux_local_key(path: &std::path::Path) -> Result<[u8; 32], String> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let file = super::open_session_storage_file(path, options)?;
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(|_| "Cannot inspect session key file")?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err("Session key file must be readable only by its owner".into());
        }
    }
    let mut encoded = String::new();
    file.take(65)
        .read_to_string(&mut encoded)
        .map_err(|_| "Invalid session key file")?;
    hex::decode(encoded.trim())
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| "Invalid session key file".into())
}

#[cfg(target_os = "linux")]
pub(super) fn linux_key(dir: &std::path::Path, create: bool) -> Result<[u8; 32], String> {
    use std::io::{Read, Write};
    let _lock = super::lock_session_storage(dir, "_session_crypto_key")?;
    let reference = dir.join(LINUX_KEY_REFERENCE);
    let local = dir.join(LINUX_LOCAL_KEY);
    if std::fs::symlink_metadata(&reference).is_err() && std::fs::symlink_metadata(&local).is_ok() {
        return read_linux_local_key(&local);
    }
    match std::fs::symlink_metadata(&reference) {
        Ok(_) => {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            let file = super::open_session_storage_file(&reference, options)?;
            let mut account = String::new();
            file.take(33)
                .read_to_string(&mut account)
                .map_err(|_| "Invalid session key reference")?;
            if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Invalid session key reference".into());
            }
            let value = linux_secret_operation(&account, None, false)?;
            return hex::decode(value)
                .map_err(|_| "Invalid session key encoding")?
                .try_into()
                .map_err(|_| "Invalid session key size".into());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {}
        Err(_) => return Err("Session encryption key reference unavailable".into()),
    }
    // A missing reference must never silently replace an existing key.
    for entry in std::fs::read_dir(dir).map_err(|_| "Cannot inspect session storage")? {
        let path = entry
            .map_err(|_| "Cannot inspect session storage entry")?
            .path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("json" | "backup")
        ) {
            continue;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let file = super::open_session_storage_file(&path, options)?;
        let mut prefix = Vec::new();
        file.take(MAGIC.len() as u64)
            .read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect existing session encryption")?;
        if prefix == MAGIC {
            return Err("Existing encrypted sessions require their original key reference".into());
        }
    }
    if !linux_secret_service_available() {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|_| "Cannot generate session key")?;
        // NamedTempFile is created with mode 0600 on Unix.
        let mut tmp =
            tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create session key file")?;
        tmp.write_all(hex::encode(key).as_bytes())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| "Cannot write session key file")?;
        tmp.persist_noclobber(&local)
            .map_err(|_| "Cannot install session key file")?;
        super::sync_session_directory(dir)?;
        eprintln!("No Secret Service available; session key stored in a user-only file");
        return Ok(key);
    }
    let mut id = [0u8; 16];
    let mut key = [0u8; 32];
    getrandom::fill(&mut id).map_err(|_| "Cannot generate key identifier")?;
    getrandom::fill(&mut key).map_err(|_| "Cannot generate session key")?;
    let account = hex::encode(id);
    let encoded = hex::encode(key);
    // Prepare the reference before touching the native store. If installation
    // fails, remove only this newly generated credential, never an old key.
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create session key reference")?;
    tmp.write_all(account.as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Cannot persist session key reference")?;
    let install = (|| -> Result<(), String> {
        linux_secret_operation(&account, Some(encoded.clone()), false)?;
        if linux_secret_operation(&account, None, false)? != encoded {
            return Err("Secret Service session key verification failed".into());
        }
        tmp.persist_noclobber(&reference)
            .map_err(|_| "Cannot install session key reference")?;
        Ok(())
    })();
    if let Err(error) = install {
        // If a reference may already exist, preserve the key rather than
        // risk making an installed reference unusable.
        if matches!(std::fs::symlink_metadata(&reference),
            Err(ref e) if e.kind() == std::io::ErrorKind::NotFound)
            && linux_secret_operation(&account, None, true).is_err()
        {
            return Err(format!(
                "{error}; cleanup of new credential could not be confirmed"
            ));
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
    #[cfg(test)]
    pub fn deleted() -> Self {
        Self {
            revision: u64::MAX,
            digest: [0; 32],
        }
    }

    /// A deletion marker that remembers when the session was deleted, so it can
    /// expire. Markers written before this carried no time (all-zero digest).
    pub fn deleted_at(epoch_secs: u64) -> Self {
        let mut digest = [0; 32];
        digest[..8].copy_from_slice(&epoch_secs.to_be_bytes());
        Self {
            revision: u64::MAX,
            digest,
        }
    }

    pub fn is_deleted(&self) -> bool {
        self.revision == u64::MAX
    }

    /// Seconds since the epoch when the session was deleted; 0 for legacy markers.
    #[cfg(any(windows, test))]
    pub fn deleted_epoch_secs(&self) -> u64 {
        u64::from_be_bytes(self.digest[..8].try_into().unwrap_or([0; 8]))
    }

    fn is_well_formed_deletion(&self) -> bool {
        self.is_deleted() && self.digest[8..].iter().all(|b| *b == 0)
    }

    fn validate_successor(&self, next: &Self) -> Result<(), String> {
        if next.is_deleted() {
            if !next.is_well_formed_deletion() {
                return Err("Invalid deletion marker".into());
            }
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
        if bytes.len() != 40 {
            return Err("Invalid native session revision anchor".into());
        }
        let revision = u64::from_be_bytes(bytes[..8].try_into().map_err(|_| "Invalid revision")?);
        let digest = bytes[8..]
            .try_into()
            .map_err(|_| "Invalid session digest")?;
        let anchor = Self { revision, digest };
        if anchor.is_deleted() && !anchor.is_well_formed_deletion() {
            return Err("Invalid native session deletion marker".into());
        }
        Ok(anchor)
    }

    pub fn validate(
        &self,
        revision: u64,
        digest: &[u8; 32],
        authenticated: bool,
    ) -> Result<(), String> {
        if self.is_deleted() {
            return Err("Session was permanently deleted".into());
        }
        if revision == u64::MAX {
            return Err("Reserved session revision".into());
        }
        if !authenticated {
            return Err("Unencrypted replacement of an anchored session rejected".into());
        }
        if revision < self.revision || (revision == self.revision && digest != &self.digest) {
            return Err(
                "Session does not match its native revision anchor; explicit recovery required"
                    .into(),
            );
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
    crate::native_credentials::macos::read(ANCHOR_SERVICE, &anchor_account(path))?
        .map(|bytes| RevisionAnchor::decode(&bytes))
        .transpose()
}

#[cfg(target_os = "macos")]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    crate::native_credentials::macos::write(
        ANCHOR_SERVICE,
        &anchor_account(path),
        &anchor.encode(),
    )?;
    if read_anchor(path)?.as_ref() != Some(anchor) {
        return Err("Cannot verify native session revision anchor".into());
    }
    Ok(())
}

#[cfg(test)]
mod anchor_tests {
    use super::*;
    #[test]
    fn markers_expire_after_the_ttl_and_live_anchors_never_do() {
        let day = 86_400;
        let live = RevisionAnchor {
            revision: 4,
            digest: [3; 32],
        };
        assert_eq!(marker_action(&live, 100 * day, 7 * day), MarkerAction::Keep);
        let marker = RevisionAnchor::deleted_at(10 * day);
        assert_eq!(
            marker_action(&marker, 17 * day, 7 * day),
            MarkerAction::Keep,
            "exactly at the limit"
        );
        assert_eq!(
            marker_action(&marker, 17 * day + 1, 7 * day),
            MarkerAction::Expire
        );
        assert_eq!(
            marker_action(&marker, 5 * day, 7 * day),
            MarkerAction::Keep,
            "clock went backwards"
        );
        assert_eq!(
            marker_action(&RevisionAnchor::deleted(), 50 * day, 7 * day),
            MarkerAction::StartClock
        );
    }

    #[test]
    fn deletion_markers_carry_their_date_and_legacy_ones_still_decode() {
        let dated = RevisionAnchor::deleted_at(1_700_000_000);
        assert!(dated.is_deleted());
        assert_eq!(
            RevisionAnchor::decode(&dated.encode())
                .unwrap()
                .deleted_epoch_secs(),
            1_700_000_000
        );
        let legacy = RevisionAnchor::decode(&RevisionAnchor::deleted().encode()).unwrap();
        assert_eq!(legacy.deleted_epoch_secs(), 0);
        let mut forged = dated.encode();
        forged[20] = 1;
        assert!(
            RevisionAnchor::decode(&forged).is_err(),
            "only the first 8 digest bytes may be set"
        );
        // A live anchor can never become a dated marker's successor, and a marker never revives.
        assert!(dated.validate(7, &[1; 32], true).is_err());
        assert!(RevisionAnchor {
            revision: 3,
            digest: [2; 32]
        }
        .validate_successor(&dated)
        .is_ok());
    }

    #[test]
    fn deletion_marker_cannot_be_replaced_by_a_live_revision() {
        let live = RevisionAnchor {
            revision: 5,
            digest: [9; 32],
        };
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
        let anchor = RevisionAnchor {
            revision: 5,
            digest: [9; 32],
        };
        assert_eq!(RevisionAnchor::decode(&anchor.encode()).unwrap(), anchor);
        assert!(RevisionAnchor::decode(&[0; 39]).is_err());
        assert!(anchor.validate(4, &[9; 32], true).is_err());
        assert!(anchor.validate(5, &[8; 32], true).is_err());
        assert!(anchor.validate(5, &[9; 32], true).is_ok());
        assert!(anchor.validate(6, &[8; 32], true).is_ok());
        assert!(anchor.validate(6, &[8; 32], false).is_err());
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum MarkerAction {
    Keep,
    StartClock,
    Expire,
}

#[cfg(any(windows, test))]
fn marker_action(anchor: &RevisionAnchor, now_epoch_secs: u64, ttl_secs: u64) -> MarkerAction {
    if !anchor.is_deleted() {
        return MarkerAction::Keep;
    }
    match anchor.deleted_epoch_secs() {
        0 => MarkerAction::StartClock,
        at if now_epoch_secs.saturating_sub(at) > ttl_secs => MarkerAction::Expire,
        _ => MarkerAction::Keep,
    }
}

/// Deletion markers only guard against an old copy of a deleted session being
/// restored, so they expire (default 7 days, `LOORS_DELETION_MARKER_DAYS`).
/// Markers from before they carried a date start their clock the first time
/// they are seen. Each marker costs one Credential Manager entry, which is
/// limited, so they must not pile up.
#[cfg(all(windows, not(test)))]
pub(super) fn expire_deletion_markers(now_epoch_secs: u64) -> Result<usize, String> {
    use crate::native_credentials::windows as store;
    const PREFIX: &str = "Loors/session-revisions/v1/";
    let days = std::env::var("LOORS_DELETION_MARKER_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|d| *d >= 1)
        .unwrap_or(7);
    let ttl = days.saturating_mul(86_400);
    let mut removed = 0;
    for target in store::list_targets(PREFIX)? {
        let Some(bytes) = store::read(&target)? else {
            continue;
        };
        let Ok(anchor) = RevisionAnchor::decode(&bytes) else {
            continue;
        };
        match marker_action(&anchor, now_epoch_secs, ttl) {
            MarkerAction::Keep => {}
            MarkerAction::StartClock => store::write(
                &target,
                &RevisionAnchor::deleted_at(now_epoch_secs).encode(),
            )?,
            MarkerAction::Expire => {
                store::remove(&target)?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// Every anchor the tests write lives in the real Credential Manager, which has a
/// quota; tests remove the ones under their temp directory when they finish.
#[cfg(all(windows, test))]
fn test_anchor_registry() -> &'static std::sync::Mutex<Vec<std::path::PathBuf>> {
    static REGISTRY: std::sync::OnceLock<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

#[cfg(all(windows, test))]
pub(super) fn forget_test_anchors_under(root: &std::path::Path) {
    let mut registry = test_anchor_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.retain(|path| {
        if path.starts_with(root) {
            let _ = crate::native_credentials::windows::remove(&windows_anchor_target(path));
            false
        } else {
            true
        }
    });
}

#[cfg(windows)]
fn windows_anchor_target(path: &std::path::Path) -> String {
    format!("Loors/session-revisions/v1/{}", anchor_account(path))
}

#[cfg(windows)]
pub(super) fn read_anchor(path: &std::path::Path) -> Result<Option<RevisionAnchor>, String> {
    crate::native_credentials::windows::read(&windows_anchor_target(path))?
        .map(|bytes| RevisionAnchor::decode(&bytes))
        .transpose()
}

#[cfg(windows)]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    #[cfg(test)]
    test_anchor_registry()
        .lock()
        .unwrap()
        .push(path.to_path_buf());
    crate::native_credentials::windows::write(&windows_anchor_target(path), &anchor.encode())?;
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
    // The keyring daemon can answer slowly while a local model saturates the machine, and a
    // single slow reply must not abort a long agent turn. Only a successful reply is trusted;
    // after the last attempt the failure still stands.
    const ATTEMPTS: u32 = 3;
    let mut last_error = "Cannot determine whether a native revision anchor exists";
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
        }
        let Ok(connection) = dbus::blocking::Connection::new_session() else {
            last_error = "Cannot connect to session Secret Service";
            continue;
        };
        let proxy = connection.with_proxy(
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets",
            Duration::from_secs(15),
        );
        let attributes = HashMap::from([
            ("application", "loors"),
            ("purpose", LINUX_ANCHOR_PURPOSE),
            ("key-id", account),
        ]);
        let reply: Result<(Vec<dbus::Path<'static>>, Vec<dbus::Path<'static>>), _> = proxy
            .method_call(
                "org.freedesktop.Secret.Service",
                "SearchItems",
                (attributes,),
            );
        let Ok((unlocked, locked)) = reply else {
            last_error = "Cannot determine whether a native revision anchor exists";
            continue;
        };
        return match unlocked.len().saturating_add(locked.len()) {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("Ambiguous native session revision anchors".into()),
        };
    }
    Err(last_error.into())
}

#[cfg(target_os = "linux")]
pub(super) fn read_anchor(path: &std::path::Path) -> Result<Option<RevisionAnchor>, String> {
    if !linux_native_anchors(path) {
        return Ok(None);
    }
    let account = anchor_account(path);
    if !linux_anchor_exists(&account)? {
        return Ok(None);
    }
    let encoded = linux_secret_operation_for(LINUX_ANCHOR_PURPOSE, &account, None, false)?;
    if encoded.len() != 80 {
        return Err("Invalid native revision anchor encoding".into());
    }
    let bytes = hex::decode(encoded).map_err(|_| "Invalid native revision anchor encoding")?;
    RevisionAnchor::decode(&bytes).map(Some)
}

#[cfg(target_os = "linux")]
pub(super) fn write_anchor(path: &std::path::Path, anchor: &RevisionAnchor) -> Result<(), String> {
    if !linux_native_anchors(path) {
        return Ok(());
    }
    if let Some(previous) = read_anchor(path)? {
        previous.validate_successor(anchor)?;
    }
    let account = anchor_account(path);
    linux_secret_operation_for(
        LINUX_ANCHOR_PURPOSE,
        &account,
        Some(hex::encode(anchor.encode())),
        false,
    )?;
    if read_anchor(path)?.as_ref() != Some(anchor) {
        return Err("Cannot verify native session revision anchor".into());
    }
    Ok(())
}
