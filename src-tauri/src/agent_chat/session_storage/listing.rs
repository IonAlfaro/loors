//! Listing, loading, saving and recovering conversations, with one backup of each.

use super::encryption::{
    encode_session_storage, ensure_session_directory, observe_session_revision,
    open_session_storage_file, read_session_primary_checked, read_session_storage_with_key,
    session_file_path, validate_session_directory, SessionReadKey, MAX_SESSION_BYTES,
};
use crate::agent_chat::now_epoch_secs;
#[cfg(any(
    all(windows, not(test)),
    any(windows, target_os = "macos", target_os = "linux")
))]
use crate::agent_chat::storage_crypto;
use crate::agent_chat::types::{AgentSession, AgentSessionSummary, PermissionMode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(test)]
pub fn list_sessions_in(dir: &Path) -> Vec<AgentSessionSummary> {
    list_sessions_checked(dir).unwrap_or_default()
}

// Migrate only valid legacy JSON, under the same lock as saves/deletes.
// Preserve the original serialized bytes (including unknown future fields).
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(in super::super) fn migrate_legacy_session_file(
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
pub(in super::super) fn migrate_legacy_session_pair(dir: &Path, path: &Path) -> Result<(), String> {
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
            log::info!("Session migration deferred: {error}");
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
pub(in super::super) fn read_and_reconcile_session_locked(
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

/// How long a session read or write waits for another one on the same session to finish.
const SESSION_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

// Keep the lock file stable: deleting it would allow another process to
// lock a different inode while the original lock is still held.
pub(in super::super) fn lock_session_storage(dir: &Path, id: &str) -> Result<fs::File, String> {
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
    // Every holder keeps the lock for one read or write of the file, so wait for it briefly:
    // a turn saving while the window reloads the list must not fail with "busy".
    let deadline = std::time::Instant::now() + SESSION_LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(_) => return Err("Session storage is busy or cannot be locked".into()),
        }
    }
}

// One previous validated revision per session. The extension deliberately
// differs from .json so backups never appear as independent conversations.
pub(in super::super) fn session_backup_path(dir: &Path, id: &str) -> Result<PathBuf, String> {
    Ok(session_file_path(dir, id)?.with_extension("backup"))
}

pub(in super::super) fn replace_session_storage_file(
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

pub(in super::super) fn sync_session_directory(dir: &Path) -> Result<(), String> {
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
pub(in super::super) fn detach_session_identity(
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

pub(in super::super) const SESSION_EXPORT_FORMAT: &str = "loors-agent-sessions";
pub(in super::super) const MAX_SESSION_EXPORT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in super::super) struct SessionExport {
    pub(in super::super) format: String,
    pub(in super::super) version: u32,
    pub(in super::super) exported_at: u64,
    pub(in super::super) sessions: Vec<AgentSession>,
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

pub(in super::super) fn remove_session_storage_file(path: &Path) -> Result<(), String> {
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
