use super::*;

pub fn sessions_dir() -> PathBuf {
    crate::loors_data_dir().join("agent_sessions")
}

pub(super) const MAX_SESSION_BYTES: usize = 32 * 1024 * 1024;
// Reserve bounded space for native encryption framing.
pub(super) const MAX_SESSION_STORAGE_BYTES: usize = MAX_SESSION_BYTES + 64 * 1024;
pub(super) const SESSION_DPAPI_MAGIC: &[u8] = b"LOORS-SESSION-DPAPI-V1\0";
pub(super) const SESSION_DPAPI_BOUND_MAGIC: &[u8] = b"LOORS-SESSION-DPAPI-V2\0";

#[cfg(windows)]
pub(super) fn transform_session_dpapi(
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
        Ok(unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() })
    } else {
        Err("Windows session encryption or decryption failed".into())
    };
    if !output.pbData.is_null() {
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
pub(super) fn encode_session_storage(path: &Path, json: &[u8]) -> Result<Vec<u8>, String> {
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
pub(super) struct SessionReadKey {
    pub(super) native_error: Option<String>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(super) pending_anchor: Option<storage_crypto::RevisionAnchor>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(super) anchor_snapshot: Option<(PathBuf, Option<storage_crypto::RevisionAnchor>)>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) value: Option<Result<[u8; 32], String>>,
}

impl SessionReadKey {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(super) fn anchor_for(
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

    pub(super) fn error(&self) -> Option<String> {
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
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
        }
    }
}

#[cfg(all(test, windows))]
pub(super) fn decode_session_storage(path: &Path, raw: Vec<u8>) -> Result<Vec<u8>, String> {
    decode_session_storage_with_key(path, raw, &mut SessionReadKey::default())
}

pub(super) fn decode_session_storage_with_key(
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

pub(super) fn session_file_path(dir: &Path, id: &str) -> Result<PathBuf, String> {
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
pub(super) fn validate_session_directory(dir: &Path) -> Result<(), String> {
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

pub(super) fn ensure_session_directory(dir: &Path) -> Result<(), String> {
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

pub(super) fn open_session_storage_file(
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
pub(super) const SESSION_WITNESS_LIMIT: usize = 16384;

#[derive(Default)]
pub(super) struct SessionRevisionWitness {
    pub(super) revisions: HashMap<PathBuf, (u64, Instant)>,
}

impl SessionRevisionWitness {
    pub(super) fn observe(&mut self, path: &Path, revision: u64) -> Result<(), String> {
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

pub(super) fn observe_session_revision(path: &Path, revision: u64) -> Result<(), String> {
    static WITNESS: std::sync::OnceLock<Mutex<SessionRevisionWitness>> = std::sync::OnceLock::new();
    WITNESS
        .get_or_init(|| Mutex::new(SessionRevisionWitness::default()))
        .lock()
        .map_err(|_| "Session revision witness unavailable")?
        .observe(path, revision)
}

pub(super) fn validate_session_revision_pair(primary: u64, backup: u64) -> Result<(), String> {
    // Equal revisions are legitimate after an interrupted save: the backup
    // is published before its successor. A newer backup is never legitimate.
    if primary < backup {
        return Err("Session revision is older than its backup; explicit recovery required".into());
    }
    Ok(())
}

pub(super) fn read_session_file(path: &Path) -> Result<AgentSession, String> {
    read_session_primary_checked(path, &mut SessionReadKey::default())
}

pub(super) fn read_session_primary_checked(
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
pub(super) fn read_session_storage(path: &Path, backup: bool) -> Result<AgentSession, String> {
    read_session_storage_with_key(path, backup, &mut SessionReadKey::default())
}

pub(super) fn read_session_storage_with_key(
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

#[cfg(test)]
pub fn list_sessions_in(dir: &Path) -> Vec<AgentSessionSummary> {
    list_sessions_checked(dir).unwrap_or_default()
}

// Migrate only valid legacy JSON, under the same lock as saves/deletes.
// Preserve the original serialized bytes (including unknown future fields).
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(super) fn migrate_legacy_session_file(
    dir: &Path,
    path: &Path,
    backup: bool,
) -> Result<(), String> {
    use std::io::Read;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    let file = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("Cannot inspect legacy session".into()),
        Ok(_) => open_session_storage_file(path, options)?,
    };
    let mut prefix = Vec::new();
    let mut file = file;
    file.by_ref()
        .take(64)
        .read_to_end(&mut prefix)
        .map_err(|_| "Cannot inspect legacy session")?;
    // Only JSON objects are candidates. Never rewrite an encrypted or
    // unrecognized format as if it were plaintext.
    if prefix.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return Ok(());
    }
    let mut raw = prefix;
    let remaining = MAX_SESSION_BYTES.saturating_sub(raw.len()) + 1;
    file.take(remaining as u64)
        .read_to_end(&mut raw)
        .map_err(|_| "Cannot read legacy session")?;
    if raw.len() > MAX_SESSION_BYTES {
        return Err("Legacy session exceeds size limit".into());
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        let primary = if backup {
            path.with_extension("json")
        } else {
            path.to_path_buf()
        };
        if let Some(anchor) = storage_crypto::read_anchor(&primary)? {
            // A plaintext backup must not be re-encrypted and thereby
            // promoted to a trusted recovery source for an anchored identity.
            let _ = anchor;
            return Err("Cannot migrate plaintext replacement of a protected session".into());
        }
    }
    let session: AgentSession = match serde_json::from_slice(&raw) {
        Ok(session) => session,
        Err(_) => return Ok(()), // Preserve damaged data for explicit recovery.
    };
    let expected = if backup {
        session_backup_path(dir, &session.id)?
    } else {
        session_file_path(dir, &session.id)?
    };
    if expected != path {
        return Err("Legacy session identifier mismatch".into());
    }
    replace_session_storage_file(dir, path, &raw)?;
    sync_session_directory(dir)
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(super) fn migrate_legacy_session_pair(dir: &Path, path: &Path) -> Result<(), String> {
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid session identifier")?;
    if session_file_path(dir, id)? != path {
        return Err("Invalid session path".into());
    }
    // Avoid creating lock files or consulting keyrings for already encrypted files.
    use std::io::Read;
    let backup = session_backup_path(dir, id)?;
    let mut legacy = false;
    for candidate in [path, backup.as_path()] {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        match fs::symlink_metadata(candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("Cannot inspect session migration candidate".into()),
            Ok(_) => {}
        }
        let mut prefix = Vec::new();
        open_session_storage_file(candidate, options)?
            .take(64)
            .read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect session migration candidate")?;
        legacy |= prefix.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{');
    }
    if !legacy {
        return Ok(());
    }
    let _lock = lock_session_storage(dir, id)?;
    // Reopen under the lock: another process may already have migrated it.
    migrate_legacy_session_file(dir, &backup, true)?;
    migrate_legacy_session_file(dir, path, false)
}

pub fn list_sessions_checked(dir: &Path) -> Result<Vec<AgentSessionSummary>, String> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Cannot inspect session directory".into()),
        Ok(_) => validate_session_directory(dir)?,
    }
    #[cfg(all(windows, not(test)))]
    {
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(|| {
            let _ = storage_crypto::expire_deletion_markers(now_epoch_secs());
        });
    }
    let entries = fs::read_dir(dir).map_err(|_| "Cannot list sessions")?;
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    let mut cache = SessionReadKey::default();
    for entry in entries.flatten().take(16384) {
        if list.len() >= 4096 {
            break;
        }
        let candidate = entry.path();
        let p = match candidate.extension().and_then(|e| e.to_str()) {
            Some("json") => candidate,
            Some("backup") => candidate.with_extension("json"),
            _ => continue,
        };
        let Some(id) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if session_file_path(dir, id).ok().as_ref() != Some(&p) || !seen.insert(p.clone()) {
            continue;
        }
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        if let Err(error) = migrate_legacy_session_pair(dir, &p) {
            // Migration is opportunistic; a busy or damaged file must not
            // prevent access to other conversations or their backups.
            eprintln!("Session migration deferred: {error}");
        }
        let (session, recovery_available) = match read_session_primary_checked(&p, &mut cache) {
            Ok(session) => (Ok(session), false),
            Err(_) => {
                if let Some(error) = cache.error() {
                    return Err(error);
                }
                (
                    read_session_storage_with_key(&p.with_extension("backup"), true, &mut cache),
                    true,
                )
            }
        };
        if let Some(error) = cache.error() {
            return Err(error);
        }
        if let Ok(sess) = session {
            list.push(AgentSessionSummary {
                id: sess.id,
                title: sess.title,
                workspace: sess.workspace,
                updated_at: sess.updated_at,
                message_count: sess.messages.len(),
                recovery_available,
                permission_mode: sess.permission_mode,
                pinned: sess.pinned,
            });
        }
    }
    list.sort_by_key(|a| (std::cmp::Reverse(a.pinned), std::cmp::Reverse(a.updated_at)));
    Ok(list)
}

// Caller must hold the per-session storage lock. Use the digest of the
// exact validated ciphertext, not reserialized JSON or a second disk read.
pub(super) fn read_and_reconcile_session_locked(
    dir: &Path,
    path: &Path,
) -> Result<AgentSession, String> {
    let mut cache = SessionReadKey::default();
    let session = read_session_primary_checked(path, &mut cache)?;
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    if let Some(anchor) = cache.pending_anchor.take() {
        sync_session_directory(dir)?;
        storage_crypto::write_anchor(path, &anchor)?;
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = dir;
    Ok(session)
}

pub fn load_session_in(dir: &Path, id: &str) -> Result<AgentSession, String> {
    let path = session_file_path(dir, id)?;
    // Avoid creating storage or lock files for a nonexistent session.
    fs::symlink_metadata(&path).map_err(|_| "Session unavailable")?;
    let _lock = lock_session_storage(dir, id)?;
    read_and_reconcile_session_locked(dir, &path)
}

// Keep the lock file stable: deleting it would allow another process to
// lock a different inode while the original lock is still held.
pub(super) fn lock_session_storage(dir: &Path, id: &str) -> Result<fs::File, String> {
    let path = session_file_path(dir, id)?.with_extension("lock");
    ensure_session_directory(dir)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = open_session_storage_file(&path, options)?;
    file.try_lock()
        .map_err(|_| "Session storage is busy or cannot be locked")?;
    Ok(file)
}

// One previous validated revision per session. The extension deliberately
// differs from .json so backups never appear as independent conversations.
pub(super) fn session_backup_path(dir: &Path, id: &str) -> Result<PathBuf, String> {
    Ok(session_file_path(dir, id)?.with_extension("backup"))
}

pub(super) fn replace_session_storage_file(
    dir: &Path,
    path: &Path,
    json: &[u8],
) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    if json.len() > MAX_SESSION_BYTES {
        return Err("Session exceeds size limit".into());
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("Invalid session storage destination".into()),
        Ok(_) => {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            open_session_storage_file(path, options)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Cannot inspect session storage destination".into()),
    }
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create temporary session file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| "Cannot protect session file")?;
    }
    let encoded = encode_session_storage(path, json)?;
    tmp.write_all(&encoded)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Session write failed")?;
    tmp.persist(path)
        .map_err(|_| "Session replacement failed")?;
    Ok(Sha256::digest(&encoded).into())
}

pub(super) fn sync_session_directory(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| "Session directory durability could not be confirmed")?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub fn save_session_in(dir: &Path, session: &mut AgentSession) -> Result<(), String> {
    let p = session_file_path(dir, &session.id)?;
    let _lock = lock_session_storage(dir, &session.id)?;
    let previous = match fs::symlink_metadata(&p) {
        Ok(meta) if !meta.is_file() => return Err("Invalid session destination".into()),
        Ok(_) => {
            let previous = read_and_reconcile_session_locked(dir, &p)?;
            if previous.revision != session.revision {
                return Err("Session changed; reload before saving.".into());
            }
            Some(previous)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && session.revision == 0 => {
            observe_session_revision(&p, 0)?;
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            if storage_crypto::read_anchor(&p)?.is_some() {
                return Err(
                    "Native revision anchor exists; cannot reuse session identifier".into(),
                );
            }
            match fs::symlink_metadata(session_backup_path(dir, &session.id)?) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(
                    "Existing session backup requires explicit recovery; cannot reuse identifier"
                        .into(),
                ),
            }
        }
        Err(_) => return Err("Cannot inspect session destination or session was deleted".into()),
    };
    let mut next = session.clone();
    next.revision = session
        .revision
        .checked_add(1)
        .filter(|r| *r != u64::MAX)
        .ok_or("Session revision exhausted")?;
    let json = serde_json::to_vec(&next).map_err(|_| "Session serialization failed")?;
    if json.len() > MAX_SESSION_BYTES {
        return Err("Session exceeds size limit".into());
    }
    if let Some(previous) = previous {
        let backup = session_backup_path(dir, &session.id)?;
        let bytes =
            serde_json::to_vec(&previous).map_err(|_| "Session backup serialization failed")?;
        replace_session_storage_file(dir, &backup, &bytes)?;
        sync_session_directory(dir)?;
    }
    let _digest = replace_session_storage_file(dir, &p, &json)?;
    session.revision = next.revision;
    observe_session_revision(&p, session.revision)?;
    sync_session_directory(dir)?;
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    storage_crypto::write_anchor(&p, &storage_crypto::RevisionAnchor {
        revision: session.revision, digest: _digest,
    }).map_err(|error| {
        let diagnostic = format!("Session saved, but native revision anchor update failed; reload before retrying: {error}");
        #[cfg(feature = "desktop")]
        let _ = crate::diagnostics::record("ERROR", "session-storage", &diagnostic);
        diagnostic
    })?;
    Ok(())
}

// Restore as a new conversation: the damaged original and its backup are
// preserved and stale clients cannot acquire the recovered session's identity.
pub fn recover_session_in(dir: &Path, id: &str) -> Result<AgentSession, String> {
    let source = session_file_path(dir, id)?;
    let _lock = lock_session_storage(dir, id)?;
    let mut cache = SessionReadKey::default();
    if read_session_primary_checked(&source, &mut cache).is_ok() {
        return Err("The original session is readable; recovery is unnecessary.".into());
    }
    if let Some(error) = cache.error() {
        return Err(format!(
            "Recovery deferred until native session storage is available: {error}"
        ));
    }
    let mut recovered =
        read_session_storage_with_key(&session_backup_path(dir, id)?, true, &mut cache)?;
    detach_session_identity(&mut recovered, "recovered")?;
    recovered.title = format!("{} (recovered)", recovered.title);
    recovered.updated_at = now_epoch_secs();
    save_session_in(dir, &mut recovered)?;
    Ok(recovered)
}

// Give a conversation from another source a fresh identity. Grants, undo
// receipts and checkpoints belong to the original conversation and machine,
// so they are never carried over.
pub(super) fn detach_session_identity(
    session: &mut AgentSession,
    prefix: &str,
) -> Result<(), String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot create session identifier")?;
    session.id = format!("{prefix}-{}", hex::encode(nonce));
    session.revision = 0;
    session.pinned = false;
    session.permission_mode = PermissionMode::Ask;
    session.allowed_session_tools.clear();
    session.execution_checkpoint = None;
    for message in &mut session.messages {
        for call in &mut message.tool_calls {
            call.undo_expected_state = None;
            call.previous_content = None;
            call.file_path = None;
        }
    }
    Ok(())
}

pub(super) const SESSION_EXPORT_FORMAT: &str = "loors-agent-sessions";
pub(super) const MAX_SESSION_EXPORT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionExport {
    pub(super) format: String,
    pub(super) version: u32,
    pub(super) exported_at: u64,
    pub(super) sessions: Vec<AgentSession>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTransferSummary {
    /// Sessions written to the export or imported as new conversations.
    pub transferred: usize,
    /// Imported sessions already present unchanged on this machine.
    pub skipped: usize,
    /// Sessions that could not be read or saved.
    pub failed: usize,
}

/// Write every readable conversation to an unencrypted, portable JSON file.
/// This is the only way to move history to another machine or user account,
/// since stored sessions are bound to this machine's keyring.
pub fn export_sessions_in(
    dir: &Path,
    destination: &Path,
) -> Result<SessionTransferSummary, String> {
    use std::io::Write;
    let mut summary = SessionTransferSummary::default();
    let mut sessions = Vec::new();
    for listed in list_sessions_checked(dir)? {
        match load_session_in(dir, &listed.id) {
            Ok(session) => sessions.push(session),
            Err(_) => summary.failed += 1,
        }
    }
    summary.transferred = sessions.len();
    let export = SessionExport {
        format: SESSION_EXPORT_FORMAT.into(),
        version: 1,
        exported_at: now_epoch_secs(),
        sessions,
    };
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("Invalid export destination")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("Cannot create export file: {e}"))?;
    serde_json::to_writer(std::io::BufWriter::new(tmp.as_file_mut()), &export)
        .map_err(|e| format!("Cannot write export: {e}"))?;
    tmp.as_file_mut()
        .flush()
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| format!("Cannot write export: {e}"))?;
    tmp.persist(destination)
        .map_err(|e| format!("Cannot save export: {}", e.error))?;
    Ok(summary)
}

/// Import conversations from an export as new conversations. Sessions that
/// already exist here unchanged (same identifier and timestamp) are skipped,
/// so importing the same file twice does not duplicate history.
pub fn import_sessions_in(dir: &Path, source: &Path) -> Result<SessionTransferSummary, String> {
    use std::io::Read;
    let file = fs::File::open(source).map_err(|e| format!("Cannot open import file: {e}"))?;
    let mut raw = Vec::new();
    file.take(MAX_SESSION_EXPORT_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("Cannot read import file: {e}"))?;
    if raw.len() as u64 > MAX_SESSION_EXPORT_BYTES {
        return Err("Import file is too large".into());
    }
    let export: SessionExport =
        serde_json::from_slice(&raw).map_err(|_| "This file is not a Loors conversation export")?;
    if export.format != SESSION_EXPORT_FORMAT || export.version != 1 {
        return Err("Unsupported conversation export format or version".into());
    }
    let mut summary = SessionTransferSummary::default();
    for mut session in export.sessions {
        let unchanged = session_file_path(dir, &session.id)
            .ok()
            .filter(|path| path.exists())
            .and_then(|_| load_session_in(dir, &session.id).ok())
            .is_some_and(|local| {
                local.updated_at == session.updated_at
                    && local.messages.len() == session.messages.len()
            });
        if unchanged {
            summary.skipped += 1;
            continue;
        }
        if detach_session_identity(&mut session, "imported").is_err() {
            summary.failed += 1;
            continue;
        }
        match save_session_in(dir, &mut session) {
            Ok(()) => summary.transferred += 1,
            Err(_) => summary.failed += 1,
        }
    }
    Ok(summary)
}

pub(super) fn remove_session_storage_file(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            open_session_storage_file(path, options)?;
            fs::remove_file(path).map_err(|_| "Session deletion failed".into())
        }
        Ok(_) => Err("Invalid session file".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Cannot inspect session file".into()),
    }
}

pub fn delete_session_in(dir: &Path, id: &str) -> Result<(), String> {
    let p = session_file_path(dir, id)?;
    let _lock = lock_session_storage(dir, id)?;
    crate::tools::cancel_session_bg_tasks(id)?;
    crate::tools::cancel_session_scheduled_tasks(id)?;
    let backup = session_backup_path(dir, id)?;
    // Publish the deletion intent first. If cleanup is interrupted, neither
    // old ciphertext nor a remaining backup can revive this identity.
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        let mut exists = false;
        for path in [&p, &backup] {
            match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_file() => {
                    let mut options = fs::OpenOptions::new();
                    options.read(true);
                    open_session_storage_file(path, options)?;
                    exists = true;
                }
                Ok(_) => return Err("Invalid session deletion destination".into()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("Cannot inspect session deletion destination".into()),
            }
        }
        if exists || storage_crypto::read_anchor(&p)?.is_some() {
            storage_crypto::write_anchor(
                &p,
                &storage_crypto::RevisionAnchor::deleted_at(now_epoch_secs()),
            )?;
        }
    }
    let cleanup = (|| -> Result<(), String> {
        remove_session_storage_file(&backup)?;
        remove_session_storage_file(&p)?;
        sync_session_directory(dir)
    })();
    // Housekeeping only: a failure here must not fail the deletion.
    #[cfg(all(windows, not(test)))]
    let _ = storage_crypto::expire_deletion_markers(now_epoch_secs());
    cleanup.map_err(|error| format!("Session deletion cleanup incomplete; retry deletion: {error}"))
}

#[cfg(all(test, target_os = "linux"))]
mod linux_keyring_fallback_tests {
    use super::*;

    #[test]
    fn sessions_work_without_a_secret_service_using_a_user_only_key_file() {
        if storage_crypto::linux_secret_service_available_for_tests() {
            return; // Covered by the native keyring path on this machine.
        }
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sessions");
        let mut session: AgentSession = serde_json::from_value(json!({
            "id": "sess-a", "title": "t", "workspace": "", "modelPath": "m",
            "messages": [], "updatedAt": 1
        }))
        .unwrap();
        save_session_in(&dir, &mut session).unwrap();
        save_session_in(&dir, &mut session).unwrap();
        let key = dir.join("session-key.local");
        assert_eq!(fs::metadata(&key).unwrap().permissions().mode() & 0o077, 0);
        assert!(!dir.join("session-key.ref").exists());
        // Stored history stays encrypted with the file key.
        assert!(fs::read(dir.join("sess-a.json"))
            .unwrap()
            .starts_with(storage_crypto::MAGIC));
        assert_eq!(load_session_in(&dir, "sess-a").unwrap().revision, 2);
        // A key readable by others is refused.
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_session_in(&dir, "sess-a").is_err());
    }
}

#[cfg(test)]
mod session_transfer_tests {
    use super::*;

    fn session(id: &str, title: &str) -> AgentSession {
        serde_json::from_value(json!({
            "id": id, "title": title, "workspace": "", "modelPath": "m.gguf",
            "permissionMode": "full_auto", "allowedSessionTools": ["run_cmd"], "pinned": true,
            "messages": [{"id": "u1", "role": "user", "content": "hola", "timestamp": 1}],
            "updatedAt": 100
        }))
        .unwrap()
    }

    #[test]
    fn export_then_import_on_another_machine_creates_safe_new_conversations() {
        let source = TestRoot::new();
        let source_dir = source.path().join("sessions");
        for (id, title) in [("sess-a", "Primera"), ("sess-b", "Segunda")] {
            save_session_in(&source_dir, &mut session(id, title)).unwrap();
        }
        let file = source.path().join("export.json");
        let exported = export_sessions_in(&source_dir, &file).unwrap();
        assert_eq!(
            exported,
            SessionTransferSummary {
                transferred: 2,
                skipped: 0,
                failed: 0
            }
        );
        // The export is portable plaintext, independent of the keyring.
        let raw = fs::read_to_string(&file).unwrap();
        assert!(raw.contains("\"loors-agent-sessions\"") && raw.contains("Primera"));

        let target = TestRoot::new();
        let target_dir = target.path().join("sessions");
        let imported = import_sessions_in(&target_dir, &file).unwrap();
        assert_eq!(
            imported,
            SessionTransferSummary {
                transferred: 2,
                skipped: 0,
                failed: 0
            }
        );
        let listed = list_sessions_checked(&target_dir).unwrap();
        assert_eq!(listed.len(), 2);
        for summary in &listed {
            assert!(summary.id.starts_with("imported-"));
            let loaded = load_session_in(&target_dir, &summary.id).unwrap();
            // Grants from the original machine are never carried over.
            assert_eq!(loaded.permission_mode, PermissionMode::Ask);
            assert!(loaded.allowed_session_tools.is_empty() && !loaded.pinned);
            assert_eq!(loaded.messages[0].content, "hola");
        }
    }

    #[test]
    fn reimporting_on_the_same_machine_skips_unchanged_sessions() {
        let root = TestRoot::new();
        let dir = root.path().join("sessions");
        save_session_in(&dir, &mut session("sess-a", "Primera")).unwrap();
        let file = root.path().join("export.json");
        export_sessions_in(&dir, &file).unwrap();
        let again = import_sessions_in(&dir, &file).unwrap();
        assert_eq!(
            again,
            SessionTransferSummary {
                transferred: 0,
                skipped: 1,
                failed: 0
            }
        );
        assert_eq!(list_sessions_checked(&dir).unwrap().len(), 1);
    }

    #[test]
    fn rejects_files_that_are_not_exports() {
        let root = TestRoot::new();
        let file = root.path().join("other.json");
        fs::write(
            &file,
            r#"{"format":"something-else","version":1,"exportedAt":0,"sessions":[]}"#,
        )
        .unwrap();
        assert!(import_sessions_in(&root.path().join("sessions"), &file).is_err());
        fs::write(&file, "not json").unwrap();
        assert!(import_sessions_in(&root.path().join("sessions"), &file).is_err());
    }
}
