//! The messages exchanged with the broker, and their limits.

use super::*;
use std::collections::{HashMap, HashSet};
use std::io::{self};
use std::path::Path;

pub(super) const MAX_FILES: usize = 512;
pub(super) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

pub(in super::super) struct ApprovedFile<'a> {
    pub(in super::super) relative: &'a str,
    pub(in super::super) bytes: &'a [u8],
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Invalid staged workspace manifest",
    )
}

// Restrict non-ASCII names to Latin-1 letters with simple case pairs.
// Avoid compatibility characters, combining marks and ambiguous NTFS aliases.
pub(super) fn path_key(path: &str) -> String {
    path.to_lowercase()
}

pub(super) fn validate_path(path: &str) -> io::Result<String> {
    if path.is_empty() || path.len() > 240 {
        return Err(invalid());
    }
    let mut depth = 0;
    for component in path.split('/') {
        depth += 1;
        let lower = path_key(component);
        let safe_hidden = matches!(
            lower.as_str(),
            ".gitignore"
                | ".gitattributes"
                | ".editorconfig"
                | ".dockerignore"
                | ".prettierignore"
                | ".eslintignore"
        );
        if depth > 16 || component.is_empty() || component.len() > 100
                || (component.starts_with('.') && !safe_hidden)
                || component.starts_with(' ') || component.ends_with(' ') || component.ends_with('.')
                || !component.chars().all(|c| c.is_ascii_alphanumeric()
                    || matches!(c, '.' | '_' | '-' | ' ' | '\u{00c0}'..='\u{00d6}'
                        | '\u{00d8}'..='\u{00de}' | '\u{00e0}'..='\u{00f6}' | '\u{00f8}'..='\u{00fe}'))
            {
                return Err(invalid());
            }
        let stem = lower.split('.').next().unwrap_or("").trim_end_matches(' ');
        if matches!(
            stem,
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "com0"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt0"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
                | "credentials"
                | "secrets"
                | "id_rsa"
                | "id_ed25519"
        ) || [".pem", ".key", ".pfx", ".p12", ".kdbx"]
            .iter()
            .any(|suffix| lower.ends_with(*suffix))
        {
            return Err(invalid());
        }
    }
    Ok(path_key(path))
}

pub(in super::super) fn validate(files: &[ApprovedFile<'_>]) -> io::Result<()> {
    if files.len() > MAX_FILES {
        return Err(invalid());
    }
    let mut total = 0usize;
    let mut names = HashSet::new();
    let mut directories = HashMap::<String, &str>::new();
    for file in files {
        if file.bytes.len() > MAX_FILE_BYTES {
            return Err(invalid());
        }
        total = total.checked_add(file.bytes.len()).ok_or_else(invalid)?;
        if total > MAX_TOTAL_BYTES || !names.insert(validate_path(file.relative)?) {
            return Err(invalid());
        }
        // Reject inconsistent directory spelling, not just duplicate
        // filenames. Windows and case-sensitive test hosts must stage
        // the same directory structure.
        let mut prefix = file.relative;
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            let key = path_key(parent);
            if let Some(previous) = directories.insert(key, parent) {
                if previous != parent {
                    return Err(invalid());
                }
            }
            prefix = parent;
        }
    }
    for name in &names {
        let mut prefix = name.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if names.contains(parent) {
                return Err(invalid());
            }
            prefix = parent;
        }
    }
    Ok(())
}

// Binary wire manifest. All lengths are little-endian and checked before
// allocation. Digest protects against accidental transfer corruption;
// authorization comes from the supervisor, not from this digest.
pub(in super::super) const MAX_WIRE_BYTES: usize =
    MAX_TOTAL_BYTES + 2 + MAX_FILES * (2 + 4 + 32 + 240);

pub(in super::super) fn encode_wire(files: &[ApprovedFile<'_>]) -> io::Result<Vec<u8>> {
    validate(files)?;
    let mut frame = Vec::new();
    frame.extend_from_slice(&(files.len() as u16).to_le_bytes());
    for file in files {
        frame.extend_from_slice(&(file.relative.len() as u16).to_le_bytes());
        frame.extend_from_slice(&(file.bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(&digest(file.bytes));
        frame.extend_from_slice(file.relative.as_bytes());
        frame.extend_from_slice(file.bytes);
    }
    Ok(frame)
}

pub(in super::super) fn decode_wire(frame: &[u8]) -> io::Result<ApprovedSnapshot> {
    if frame.len() > MAX_WIRE_BYTES {
        return Err(invalid());
    }
    fn take<'a>(input: &mut &'a [u8], count: usize) -> io::Result<&'a [u8]> {
        if count > input.len() {
            return Err(invalid());
        }
        let (head, rest) = input.split_at(count);
        *input = rest;
        Ok(head)
    }
    let mut input = frame;
    let count =
        u16::from_le_bytes(take(&mut input, 2)?.try_into().map_err(|_| invalid())?) as usize;
    if count > MAX_FILES {
        return Err(invalid());
    }
    let mut files = Vec::with_capacity(count);
    let mut total = 0usize;
    for _ in 0..count {
        let name_len =
            u16::from_le_bytes(take(&mut input, 2)?.try_into().map_err(|_| invalid())?) as usize;
        let data_len =
            u32::from_le_bytes(take(&mut input, 4)?.try_into().map_err(|_| invalid())?) as usize;
        if name_len == 0 || name_len > 240 || data_len > MAX_FILE_BYTES {
            return Err(invalid());
        }
        total = total.checked_add(data_len).ok_or_else(invalid)?;
        if total > MAX_TOTAL_BYTES {
            return Err(invalid());
        }
        let expected = take(&mut input, 32)?;
        let name = std::str::from_utf8(take(&mut input, name_len)?).map_err(|_| invalid())?;
        validate_path(name)?;
        let bytes = take(&mut input, data_len)?;
        if digest(bytes).as_slice() != expected {
            return Err(invalid());
        }
        files.push((name.to_owned(), bytes.to_vec()));
    }
    if !input.is_empty() {
        return Err(invalid());
    }
    let snapshot = ApprovedSnapshot { files };
    validate(&snapshot.files())?;
    Ok(snapshot)
}

#[cfg(windows)]
pub(in super::super) fn prepare_authorized_snapshot(
    project: &Path,
    names: &[String],
    cancelled: &std::sync::atomic::AtomicBool,
    approve: impl FnOnce(&Path, &[String]) -> bool,
) -> io::Result<ApprovedSnapshot> {
    use std::sync::atomic::Ordering;
    let interrupted = || {
        io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer transfer cancelled",
        )
    };
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    if !project.is_absolute() || names.is_empty() || names.len() > MAX_FILES {
        return Err(invalid());
    }
    let manifest: Vec<_> = names
        .iter()
        .map(|name| ApprovedFile {
            relative: name.as_str(),
            bytes: &[],
        })
        .collect();
    validate(&manifest)?;
    let root = super::super::authorize_workspace(project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    // Hold the canonical project root through approval and snapshot.
    // Never allow the journal, wire manifest, or model to select a
    // different root during the transfer.
    let _root = open_native_directory(&root)?;
    if !approve(&root, names) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Project file transfer not approved",
        ));
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    let current = super::super::authorize_workspace(&root).map_err(|_| invalid())?;
    if current != root {
        return Err(invalid());
    }
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let snapshot = read_verified_root(&root, &names)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    Ok(snapshot)
}

// The approval must explicitly cover possible creation, replacement
// and deletion of each named path. This operation is distinct from
// replacement-only approval; never reuse an existing command grant.
#[cfg(windows)]
pub(in super::super) fn prepare_authorized_lifecycle(
    project: &Path,
    names: &[String],
    cancelled: &std::sync::atomic::AtomicBool,
    approve_lifecycle: impl FnOnce(&Path, &[String]) -> bool,
) -> io::Result<(std::path::PathBuf, std::fs::File, LifecycleSnapshot)> {
    use std::sync::atomic::Ordering;
    let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "Lifecycle transfer cancelled");
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    if !project.is_absolute() || names.is_empty() || names.len() > MAX_FILES {
        return Err(invalid());
    }
    let manifest: Vec<_> = names
        .iter()
        .map(|name| ApprovedFile {
            relative: name.as_str(),
            bytes: &[],
        })
        .collect();
    validate(&manifest)?;
    let root = super::super::authorize_workspace(project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    let pinned = open_native_directory(&root)?;
    if !approve_lifecycle(&root, names) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Lifecycle transfer not approved",
        ));
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    let current = super::super::authorize_workspace(&root).map_err(|_| invalid())?;
    if current != root {
        return Err(invalid());
    }
    verify_native_handle(&pinned, &root, true)?;
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let snapshot = read_lifecycle_root(&root, &names, true)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    Ok((root, pinned, snapshot))
}

pub(super) fn plain_directory(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(invalid());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
    }
    Ok(())
}

// The caller must pass a project root chosen by trusted policy/UI, not
// by the sandbox or model. Only explicitly approved relative names are
// read; the broker itself never receives unrestricted filesystem access.
#[cfg(any(windows, test))]
pub(in super::super) struct ApprovedSnapshot {
    pub(super) files: Vec<(String, Vec<u8>)>,
}

#[cfg(any(windows, test))]
impl ApprovedSnapshot {
    pub(in super::super) fn files(&self) -> Vec<ApprovedFile<'_>> {
        self.files
            .iter()
            .map(|(relative, bytes)| ApprovedFile {
                relative: relative.as_str(),
                bytes: bytes.as_slice(),
            })
            .collect()
    }
}

// A lifecycle snapshot records the state of every explicitly selected
// path, including absent destinations. Empty files are not absent files.
// No directory mutation or unrestricted discovery is authorized here.
#[derive(Debug, PartialEq, Eq)]
pub(in super::super) struct LifecycleSnapshot {
    pub(super) entries: Vec<(String, Option<Vec<u8>>)>,
    // Native host-only metadata. It is never included in the broker
    // wire format or accepted from a decoded sandbox reply.
    pub(super) bindings: HashMap<String, LifecycleBinding>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct LifecycleBinding {
    pub(super) directories: Vec<RecoveryFileIdentity>,
    pub(super) identity: Option<RecoveryFileIdentity>,
}

#[derive(Debug, PartialEq, Eq)]
pub(in super::super) enum LifecycleChange {
    Create {
        relative: String,
        bytes: Vec<u8>,
    },
    Replace {
        relative: String,
        original_sha256: [u8; 32],
        bytes: Vec<u8>,
    },
    Delete {
        relative: String,
        original_sha256: [u8; 32],
    },
}

pub(in super::super) const MAX_ABSENT_WIRE_BYTES: usize = 2 + MAX_FILES * (2 + 4 + 32 + 240);
pub(in super::super) const MAX_LIFECYCLE_BYTES: usize = 8 + MAX_WIRE_BYTES + MAX_ABSENT_WIRE_BYTES;

impl LifecycleSnapshot {
    pub(in super::super) fn state(&self, relative: &str) -> Option<Option<&[u8]>> {
        self.entries
            .iter()
            .find(|(name, _)| name == relative)
            .map(|(_, bytes)| bytes.as_deref())
    }

    pub(in super::super) fn paths(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|(relative, _)| relative.as_str())
            .collect()
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        let paths: Vec<_> = self
            .entries
            .iter()
            .map(|(relative, bytes)| ApprovedFile {
                relative,
                bytes: bytes.as_deref().unwrap_or(&[]),
            })
            .collect();
        validate(&paths)
    }

    // Separate manifests encode present files and explicitly absent
    // paths. Both are validated again as one namespace after decoding.
    // No absent entry can carry bytes or collide with a present entry.
    pub(in super::super) fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let mut present = Vec::new();
        let mut absent = Vec::new();
        for (relative, bytes) in &self.entries {
            match bytes {
                Some(bytes) => present.push(ApprovedFile { relative, bytes }),
                None => absent.push(ApprovedFile {
                    relative,
                    bytes: &[],
                }),
            }
        }
        let present = encode_wire(&present)?;
        let absent = encode_wire(&absent)?;
        let mut wire = b"LOL1".to_vec();
        wire.extend_from_slice(&(present.len() as u32).to_le_bytes());
        wire.extend_from_slice(&present);
        wire.extend_from_slice(&absent);
        Ok(wire)
    }

    pub(in super::super) fn decode(wire: &[u8]) -> io::Result<Self> {
        if wire.len() < 12 || wire.len() > MAX_LIFECYCLE_BYTES || &wire[..4] != b"LOL1" {
            return Err(invalid());
        }
        let length = u32::from_le_bytes(wire[4..8].try_into().map_err(|_| invalid())?) as usize;
        if length > MAX_WIRE_BYTES
            || length > wire.len() - 8
            || wire.len() - 8 - length > MAX_ABSENT_WIRE_BYTES
        {
            return Err(invalid());
        }
        let present = decode_wire(&wire[8..8 + length])?;
        let absent = decode_wire(&wire[8 + length..])?;
        if present.files.len() + absent.files.len() > MAX_FILES
            || absent.files.iter().any(|(_, bytes)| !bytes.is_empty())
        {
            return Err(invalid());
        }
        let mut entries: Vec<_> = present
            .files
            .into_iter()
            .map(|(name, bytes)| (name, Some(bytes)))
            .collect();
        entries.extend(absent.files.into_iter().map(|(name, _)| (name, None)));
        let snapshot = Self {
            entries,
            bindings: HashMap::new(),
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub(in super::super) fn changes(&self, after: Self) -> io::Result<Vec<LifecycleChange>> {
        self.validate()?;
        after.validate()?;
        if self.entries.len() != after.entries.len() {
            return Err(invalid());
        }
        let mut after: HashMap<_, _> = after.entries.into_iter().collect();
        let mut changes = Vec::new();
        // Derive every proposal from the supervisor's original state.
        // A missing entry in a reply is malformed, not a deletion.
        for (relative, before) in &self.entries {
            let current = after.remove(relative).ok_or_else(invalid)?;
            match (before, current) {
                (None, None) => (),
                (None, Some(bytes)) => changes.push(LifecycleChange::Create {
                    relative: relative.clone(),
                    bytes,
                }),
                (Some(before), None) => changes.push(LifecycleChange::Delete {
                    relative: relative.clone(),
                    original_sha256: digest(before),
                }),
                (Some(before), Some(bytes)) if before != &bytes => {
                    changes.push(LifecycleChange::Replace {
                        relative: relative.clone(),
                        original_sha256: digest(before),
                        bytes,
                    })
                }
                (Some(_), Some(_)) => (),
            }
        }
        if !after.is_empty() {
            return Err(invalid());
        }
        Ok(changes)
    }
}

// Existing replacement-only protocol remains unchanged until lifecycle
// approval, recovery and application are implemented end to end.
// No implicit creations, deletions, or writes to the original project.
pub(in super::super) struct ProposedReplacement {
    pub(in super::super) relative: String,
    pub(in super::super) original_sha256: [u8; 32],
    pub(in super::super) replacement: Vec<u8>,
}

pub(super) fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}
