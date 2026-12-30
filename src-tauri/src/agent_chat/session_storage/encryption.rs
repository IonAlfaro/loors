//! Encryption of saved conversations and the key it uses on each system.

use super::listing::session_backup_path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::agent_chat::permissions;
use crate::agent_chat::storage_crypto;
use crate::agent_chat::types::AgentSession;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

pub fn sessions_dir() -> PathBuf {
    crate::paths::loors_data_dir().join("agent_sessions")
}

pub(in super::super) const MAX_SESSION_BYTES: usize = 32 * 1024 * 1024;
// Reserve bounded space for native encryption framing.
pub(in super::super) const MAX_SESSION_STORAGE_BYTES: usize = MAX_SESSION_BYTES + 64 * 1024;
pub(in super::super) const SESSION_DPAPI_MAGIC: &[u8] = b"LOORS-SESSION-DPAPI-V1\0";
pub(in super::super) const SESSION_DPAPI_BOUND_MAGIC: &[u8] = b"LOORS-SESSION-DPAPI-V2\0";

#[cfg(windows)]
pub(in super::super) fn transform_session_dpapi(
    bytes: &[u8],
    protect: bool,
    binding: Option<&Path>,
) -> Result<Vec<u8>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    if bytes.is_empty() || bytes.len() > MAX_SESSION_STORAGE_BYTES {
        return Err("Invalid encrypted session size".into());
    }
    let mut input = bytes.to_vec();
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let mut entropy = binding
        .map(|path| {
            use sha2::{Digest, Sha256};
            let mut hash = Sha256::new();
            hash.update(b"Loors/session/DPAPI/v2\0");
            hash.update(path.file_name().unwrap_or_default().as_encoded_bytes());
            hash.finalize().to_vec()
        })
        .unwrap_or_default();
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let entropy_ptr = if binding.is_some() {
        &entropy_blob as *const CRYPT_INTEGER_BLOB
    } else {
        null()
    };
    // SAFETY: the input blob points into a buffer that outlives the call, the entropy pointer is null or points to a blob that outlives it, and `output` is a zeroed blob the API fills in.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input_blob,
                null(),
                entropy_ptr,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input_blob,
                null_mut(),
                entropy_ptr,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    let result = if ok != 0
        && !output.pbData.is_null()
        && output.cbData != 0
        && output.cbData as usize <= MAX_SESSION_STORAGE_BYTES
    {
        // SAFETY: `pbData` is non-null and `cbData` is non-zero and within the size cap (checked just above); the buffer was allocated by the Crypt API.
        Ok(unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() })
    } else {
        Err("Windows session encryption or decryption failed".into())
    };
    if !output.pbData.is_null() {
        // SAFETY: `pbData` is non-null (checked) and was allocated by the Crypt API, which requires LocalFree; it is not used afterwards.
        unsafe {
            LocalFree(output.pbData.cast());
        }
    }
    result
}

// The early return is needed on Windows builds, where later blocks exist.
#[cfg_attr(
    any(target_os = "macos", target_os = "linux"),
    allow(clippy::needless_return)
)]
pub(in super::super) fn encode_session_storage(
    path: &Path,
    json: &[u8],
) -> Result<Vec<u8>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let dir = path.parent().ok_or("Invalid session path")?;
        let binding = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid session filename")?;
        #[cfg(target_os = "macos")]
        let key = storage_crypto::macos_key(dir, true)?;
        #[cfg(target_os = "linux")]
        let key = storage_crypto::linux_key(dir, true)?;
        return storage_crypto::seal(&key, binding, json);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = path;
    #[cfg(windows)]
    {
        let encrypted = transform_session_dpapi(json, true, Some(path))?;
        let mut framed = SESSION_DPAPI_BOUND_MAGIC.to_vec();
        framed.extend_from_slice(&encrypted);
        if framed.len() > MAX_SESSION_STORAGE_BYTES {
            return Err("Encrypted session exceeds size limit".into());
        }
        Ok(framed)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    Ok(json.to_vec())
}

// A key is reused only for a single storage operation, never globally.
#[derive(Default)]
pub(in super::super) struct SessionReadKey {
    pub(in super::super) native_error: Option<String>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(in super::super) pending_anchor: Option<storage_crypto::RevisionAnchor>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(in super::super) anchor_snapshot: Option<(PathBuf, Option<storage_crypto::RevisionAnchor>)>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(in super::super) value: Option<Result<[u8; 32], String>>,
}

impl SessionReadKey {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(in super::super) fn anchor_for(
        &mut self,
        primary: &Path,
    ) -> Result<Option<storage_crypto::RevisionAnchor>, String> {
        if let Some((path, anchor)) = &self.anchor_snapshot {
            if path == primary {
                return Ok(anchor.clone());
            }
        }
        match storage_crypto::read_anchor(primary) {
            Ok(anchor) => {
                self.anchor_snapshot = Some((primary.to_path_buf(), anchor.clone()));
                Ok(anchor)
            }
            Err(error) => {
                self.native_error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub(in super::super) fn error(&self) -> Option<String> {
        if let Some(error) = &self.native_error {
            return Some(error.clone());
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(Err(error)) = &self.value {
            return Some(error.clone());
        }
        None
    }
}

impl Drop for SessionReadKey {
    fn drop(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(Ok(key)) = &mut self.value {
            for byte in key {
                // SAFETY: `byte` is a valid, exclusive reference into the key buffer; the
                // volatile write keeps the compiler from optimising the zeroing away.
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
        }
    }
}

#[cfg(all(test, windows))]
pub(in super::super) fn decode_session_storage(
    path: &Path,
    raw: Vec<u8>,
) -> Result<Vec<u8>, String> {
    decode_session_storage_with_key(path, raw, &mut SessionReadKey::default())
}

pub(in super::super) fn decode_session_storage_with_key(
    path: &Path,
    raw: Vec<u8>,
    cache: &mut SessionReadKey,
) -> Result<Vec<u8>, String> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = cache;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if raw.starts_with(storage_crypto::MAGIC) {
        let dir = path.parent().ok_or("Invalid session path")?;
        let binding = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid session filename")?;
        let key = cache
            .value
            .get_or_insert_with(|| {
                #[cfg(target_os = "macos")]
                {
                    storage_crypto::macos_key(dir, false)
                }
                #[cfg(target_os = "linux")]
                {
                    storage_crypto::linux_key(dir, false)
                }
            })
            .as_ref()
            .map_err(Clone::clone)?;
        return storage_crypto::open(key, binding, &raw);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = path;
    if let Some(encrypted) = raw.strip_prefix(SESSION_DPAPI_BOUND_MAGIC) {
        #[cfg(windows)]
        {
            return transform_session_dpapi(encrypted, false, Some(path));
        }
        #[cfg(not(windows))]
        {
            let _ = encrypted;
            return Err("This session is protected by Windows user encryption".into());
        }
    }
    if let Some(encrypted) = raw.strip_prefix(SESSION_DPAPI_MAGIC) {
        #[cfg(windows)]
        {
            return transform_session_dpapi(encrypted, false, None);
        }
        #[cfg(not(windows))]
        {
            let _ = encrypted;
            return Err("This session is protected by Windows user encryption".into());
        }
    }
    // Existing plaintext sessions remain readable and are encrypted on the
    // next successful Windows save. New Windows writes never fall back.
    Ok(raw)
}

pub(in super::super) fn session_file_path(dir: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid session identifier".into());
    }
    Ok(dir.join(format!("{id}.json")))
}

// Validate the immediate storage directory without following a final symlink.
// Ancestor identity still requires directory-relative operations.
pub(in super::super) fn validate_session_directory(dir: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(dir).map_err(|_| "Session directory unavailable")?;
    if !metadata.is_dir() {
        return Err("Invalid session directory".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Session directory is a reparse point".into());
        }
    }
    Ok(())
}

pub(in super::super) fn ensure_session_directory(dir: &Path) -> Result<(), String> {
    // Refuse an existing redirected immediate parent before creating anything.
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        match fs::symlink_metadata(parent) {
            Ok(_) => validate_session_directory(parent)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("Cannot inspect session directory parent".into()),
        }
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|_| "Cannot create session directory")?;
    validate_session_directory(dir)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        #[cfg(target_os = "linux")]
        let flags = (rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW).bits() as i32;
        #[cfg(target_os = "macos")]
        let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW;
        let handle = fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(dir)
            .map_err(|_| "Cannot open session directory safely")?;
        let permissions = handle
            .metadata()
            .map_err(|_| "Cannot inspect session directory")?
            .permissions();
        if permissions.mode() & 0o077 != 0 {
            handle
                .set_permissions(fs::Permissions::from_mode(0o700))
                .map_err(|_| "Cannot restrict session directory permissions")?;
        }
    }
    Ok(())
}

pub(in super::super) fn open_session_storage_file(
    path: &Path,
    mut options: fs::OpenOptions,
) -> Result<fs::File, String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        );
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot open session storage file")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Cannot inspect session storage file")?;
    if !metadata.is_file() {
        return Err("Invalid session storage file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err("Invalid session storage file link count".into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Session storage file is a reparse point".into());
        }
    }
    Ok(file)
}

// In-process witness: protects previously observed revisions even if both
// disk copies are replaced. This is intentionally not a durable trust anchor.
pub(in super::super) const SESSION_WITNESS_LIMIT: usize = 16384;

#[derive(Default)]
pub(in super::super) struct SessionRevisionWitness {
    pub(in super::super) revisions: HashMap<PathBuf, (u64, Instant)>,
}

impl SessionRevisionWitness {
    pub(in super::super) fn observe(&mut self, path: &Path, revision: u64) -> Result<(), String> {
        if let Some((highest, accessed)) = self.revisions.get_mut(path) {
            if revision < *highest {
                return Err("Session revision is older than a previously observed revision; explicit recovery required".into());
            }
            *highest = revision;
            *accessed = Instant::now();
            return Ok(());
        }
        if self.revisions.len() >= SESSION_WITNESS_LIMIT {
            if let Some(oldest) = self
                .revisions
                .iter()
                .min_by_key(|(_, (_, accessed))| *accessed)
                .map(|(path, _)| path.clone())
            {
                self.revisions.remove(&oldest);
            }
        }
        self.revisions
            .insert(path.to_path_buf(), (revision, Instant::now()));
        Ok(())
    }
}

pub(in super::super) fn observe_session_revision(path: &Path, revision: u64) -> Result<(), String> {
    static WITNESS: std::sync::OnceLock<Mutex<SessionRevisionWitness>> = std::sync::OnceLock::new();
    WITNESS
        .get_or_init(|| Mutex::new(SessionRevisionWitness::default()))
        .lock()
        .map_err(|_| "Session revision witness unavailable")?
        .observe(path, revision)
}

pub(in super::super) fn validate_session_revision_pair(
    primary: u64,
    backup: u64,
) -> Result<(), String> {
    // Equal revisions are legitimate after an interrupted save: the backup
    // is published before its successor. A newer backup is never legitimate.
    if primary < backup {
        return Err("Session revision is older than its backup; explicit recovery required".into());
    }
    Ok(())
}

pub(in super::super) fn read_session_file(path: &Path) -> Result<AgentSession, String> {
    read_session_primary_checked(path, &mut SessionReadKey::default())
}

pub(in super::super) fn read_session_primary_checked(
    path: &Path,
    cache: &mut SessionReadKey,
) -> Result<AgentSession, String> {
    // Each primary/backup pair gets one fresh native snapshot. Authoritative
    // loads, saves and recoveries hold the per-session lock; listing is advisory.
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        cache.anchor_snapshot = None;
        cache.pending_anchor = None;
    }
    // Read the backup first to avoid mistaking a concurrent successful save
    // for a rollback. A damaged backup does not invalidate a readable primary.
    let backup = read_session_storage_with_key(&path.with_extension("backup"), true, cache).ok();
    if let Some(error) = cache.error() {
        return Err(error);
    }
    let primary = read_session_storage_with_key(path, false, cache)?;
    if let Some(backup) = backup {
        validate_session_revision_pair(primary.revision, backup.revision)?;
    }
    observe_session_revision(path, primary.revision)?;
    Ok(primary)
}

#[cfg(test)]
pub(in super::super) fn read_session_storage(
    path: &Path,
    backup: bool,
) -> Result<AgentSession, String> {
    read_session_storage_with_key(path, backup, &mut SessionReadKey::default())
}

pub(in super::super) fn read_session_storage_with_key(
    path: &Path,
    backup: bool,
    cache: &mut SessionReadKey,
) -> Result<AgentSession, String> {
    use std::io::Read;
    validate_session_directory(path.parent().ok_or("Invalid session path")?)?;
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    let native_anchor = {
        if !backup {
            cache.pending_anchor = None;
        }
        let primary = if backup {
            path.with_extension("json")
        } else {
            path.to_path_buf()
        };
        let anchor = cache.anchor_for(&primary)?;
        if anchor.as_ref().is_some_and(|a| a.is_deleted()) {
            return Err("Session was permanently deleted".into());
        }
        anchor
    };
    let mut options = fs::OpenOptions::new();
    options.read(true);
    let file = open_session_storage_file(path, options)?;
    let meta = file.metadata().map_err(|_| "Session unavailable")?;
    if meta.len() > MAX_SESSION_STORAGE_BYTES as u64 {
        return Err("Invalid session file or size".into());
    }
    let mut raw = Vec::new();
    file.take(MAX_SESSION_STORAGE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Session read failed")?;
    if raw.len() > MAX_SESSION_STORAGE_BYTES {
        return Err("Session exceeds size limit".into());
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    let anchor_input = {
        #[cfg(windows)]
        let authenticated = raw.starts_with(SESSION_DPAPI_BOUND_MAGIC);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let authenticated = raw.starts_with(storage_crypto::MAGIC);
        if backup {
            if native_anchor.is_some() && !authenticated {
                return Err("Unauthenticated backup of a protected session rejected".into());
            }
            None
        } else {
            use sha2::{Digest, Sha256};
            Some((<[u8; 32]>::from(Sha256::digest(&raw)), authenticated))
        }
    };
    let raw = decode_session_storage_with_key(path, raw, cache)?;
    if raw.len() > MAX_SESSION_BYTES {
        return Err("Session exceeds size limit".into());
    }
    let session: AgentSession = serde_json::from_slice(&raw).map_err(|_| "Invalid session JSON")?;
    if session.revision == u64::MAX {
        return Err("Reserved session revision".into());
    }
    let dir = path.parent().ok_or("Invalid session path")?;
    let expected = if backup {
        session_backup_path(dir, &session.id)?
    } else {
        session_file_path(dir, &session.id)?
    };
    if expected != path {
        return Err("Session identifier mismatch".into());
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    if let Some((digest, authenticated)) = anchor_input {
        if let Some(anchor) = &native_anchor {
            anchor.validate(session.revision, &digest, authenticated)?;
        }
        // Only a successfully decrypted, filename-bound primary may
        // advance a missing or lagging anchor. Backup reads never do.
        if authenticated
            && native_anchor
                .as_ref()
                .is_none_or(|a| a.revision < session.revision)
        {
            cache.pending_anchor = Some(storage_crypto::RevisionAnchor {
                revision: session.revision,
                digest,
            });
        }
    }
    Ok(session)
}
