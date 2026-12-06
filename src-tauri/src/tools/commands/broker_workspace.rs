
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::Path;

const MAX_FILES: usize = 512;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct ApprovedFile<'a> {
    pub(super) relative: &'a str,
    pub(super) bytes: &'a [u8],
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Invalid staged workspace manifest",
    )
}

// Restrict non-ASCII names to Latin-1 letters with simple case pairs.
// Avoid compatibility characters, combining marks and ambiguous NTFS aliases.
fn path_key(path: &str) -> String {
    path.to_lowercase()
}

fn validate_path(path: &str) -> io::Result<String> {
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

pub(super) fn validate(files: &[ApprovedFile<'_>]) -> io::Result<()> {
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
pub(super) const MAX_WIRE_BYTES: usize = MAX_TOTAL_BYTES + 2 + MAX_FILES * (2 + 4 + 32 + 240);

pub(super) fn encode_wire(files: &[ApprovedFile<'_>]) -> io::Result<Vec<u8>> {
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

pub(super) fn decode_wire(frame: &[u8]) -> io::Result<ApprovedSnapshot> {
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
pub(super) fn prepare_authorized_snapshot(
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
    let root = super::authorize_workspace(project).map_err(|_| invalid())?;
    super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
    let current = super::authorize_workspace(&root).map_err(|_| invalid())?;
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
pub(super) fn prepare_authorized_lifecycle(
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
    let root = super::authorize_workspace(project).map_err(|_| invalid())?;
    super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
    let current = super::authorize_workspace(&root).map_err(|_| invalid())?;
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

fn plain_directory(path: &Path) -> io::Result<()> {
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
pub(super) struct ApprovedSnapshot {
    files: Vec<(String, Vec<u8>)>,
}

#[cfg(any(windows, test))]
impl ApprovedSnapshot {
    pub(super) fn files(&self) -> Vec<ApprovedFile<'_>> {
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
pub(super) struct LifecycleSnapshot {
    entries: Vec<(String, Option<Vec<u8>>)>,
    // Native host-only metadata. It is never included in the broker
    // wire format or accepted from a decoded sandbox reply.
    bindings: HashMap<String, LifecycleBinding>,
}

#[derive(Debug, PartialEq, Eq)]
struct LifecycleBinding {
    directories: Vec<RecoveryFileIdentity>,
    identity: Option<RecoveryFileIdentity>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LifecycleChange {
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

pub(super) const MAX_ABSENT_WIRE_BYTES: usize = 2 + MAX_FILES * (2 + 4 + 32 + 240);
pub(super) const MAX_LIFECYCLE_BYTES: usize = 8 + MAX_WIRE_BYTES + MAX_ABSENT_WIRE_BYTES;

impl LifecycleSnapshot {
    pub(super) fn state(&self, relative: &str) -> Option<Option<&[u8]>> {
        self.entries
            .iter()
            .find(|(name, _)| name == relative)
            .map(|(_, bytes)| bytes.as_deref())
    }

    pub(super) fn paths(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|(relative, _)| relative.as_str())
            .collect()
    }

    fn validate(&self) -> io::Result<()> {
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
    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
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

    pub(super) fn decode(wire: &[u8]) -> io::Result<Self> {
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

    pub(super) fn changes(&self, after: Self) -> io::Result<Vec<LifecycleChange>> {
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
pub(super) struct ProposedReplacement {
    pub(super) relative: String,
    pub(super) original_sha256: [u8; 32],
    pub(super) replacement: Vec<u8>,
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

pub(super) fn propose(
    original: &ApprovedSnapshot,
    modified: ApprovedSnapshot,
) -> io::Result<Vec<ProposedReplacement>> {
    validate(&original.files())?;
    validate(&modified.files())?;
    if original.files.len() != modified.files.len() {
        return Err(invalid());
    }
    let mut proposals = Vec::new();
    // Both snapshots are read in the order of the approved manifest.
    for ((name, before), (after_name, after)) in original.files.iter().zip(modified.files) {
        if *name != after_name {
            return Err(invalid());
        }
        if *before != after {
            proposals.push(ProposedReplacement {
                relative: name.clone(),
                original_sha256: digest(before),
                replacement: after,
            });
        }
    }
    Ok(proposals)
}

// The broker returns changed file bytes, not authority to write a path
// or a claimed original digest. Reconstruct proposals using the exact
// snapshot retained by the supervisor.
pub(super) fn proposals_from_wire(
    original: &[ApprovedFile<'_>],
    wire: &[u8],
) -> io::Result<Vec<ProposedReplacement>> {
    validate(original)?;
    let modified = decode_wire(wire)?;
    let mut proposals = Vec::new();
    for file in modified.files() {
        let before = original
            .iter()
            .find(|entry| entry.relative == file.relative)
            .ok_or_else(invalid)?;
        if before.bytes == file.bytes {
            return Err(invalid());
        }
        proposals.push(ProposedReplacement {
            relative: file.relative.to_owned(),
            original_sha256: digest(before.bytes),
            replacement: file.bytes.to_vec(),
        });
    }
    Ok(proposals)
}

// Preflight only. The eventual writer must recheck the original bytes
// under an exclusive write protocol, not rely on this check alone.
pub(super) fn verify_originals(
    proposals: &[ProposedReplacement],
    current: &ApprovedSnapshot,
) -> io::Result<()> {
    if proposals.len() > MAX_FILES {
        return Err(invalid());
    }
    validate(&current.files())?;
    let manifest: Vec<_> = proposals
        .iter()
        .map(|p| ApprovedFile {
            relative: &p.relative,
            bytes: &p.replacement,
        })
        .collect();
    validate(&manifest)?;
    for proposal in proposals {
        let (_, bytes) = current
            .files
            .iter()
            .find(|(name, _)| name == &proposal.relative)
            .ok_or_else(invalid)?;
        if digest(bytes) != proposal.original_sha256 {
            return Err(io::Error::other(
                "Original project file changed since approval",
            ));
        }
    }
    Ok(())
}

// Journal records are authenticated and encrypted using user-scoped
// DPAPI on Windows. Do not persist the original bytes in plaintext.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryRecord {
    version: u32,
    project: String,
    relative: String,
    original_sha256: [u8; 32],
    replacement_sha256: [u8; 32],
    original_base64: String,
    // Missing and empty files are distinct. Version 1 records omit
    // both flags; version 2 permits exactly one absent endpoint.
    #[serde(default, skip_serializing_if = "is_false")]
    original_absent: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    replacement_absent: bool,
    // Version 3 deletion records preserve native file timestamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_times: Option<RecoveryTimes>,
    // Version 4 also retains the security descriptor returned by the
    // operating system. Never pass decoded journal bytes to native APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_security: Option<String>,
    // Version 5 adds an OS-generated SDDL representation of a
    // protected DACL. Decoded binary descriptors remain comparison-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_protected_dacl: Option<String>,
    // Version 6 identifies a successfully created native file object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_identity: Option<RecoveryFileIdentity>,
    // Version 7 binds in-place replacement to the actual file and
    // every directory from the approved project root to its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacement_identity: Option<RecoveryFileIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacement_directories: Option<Vec<RecoveryFileIdentity>>,
    // Optional association with an agent review batch. This is metadata
    // only, not authorization to apply or undo the entire batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<RecoveryGroup>,
    // Source journal for an inverse performed by a batch. This link
    // is persisted inside DPAPI, never accepted from the renderer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inverse_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecoveryGroup {
    pub(super) id: String,
    pub(super) ordinal: usize,
    pub(super) proposed: usize,
}

impl RecoveryGroup {
    fn validate(&self) -> io::Result<()> {
        if self.id.len() != 32
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.ordinal == 0
            || self.ordinal > self.proposed
            || self.proposed > MAX_FILES
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryFileIdentity {
    volume: u64,
    file_id: [u8; 16],
    created: u64,
}

impl RecoveryFileIdentity {
    fn validate(&self) -> io::Result<()> {
        if self.file_id == [0; 16] || self.created == 0 || self.created > i64::MAX as u64 {
            return Err(invalid());
        }
        Ok(())
    }
}

fn validate_protected_dacl(sddl: &str) -> io::Result<()> {
    // Only a protected discretionary ACL, never an owner, group, audit
    // or unprotected ACL supplied by the recovery record.
    if !sddl.starts_with("D:P")
        || sddl.len() > MAX_RECOVERY_SECURITY_BYTES
        || sddl.matches("D:").count() != 1
        || sddl.contains('\0')
        || sddl.contains("O:")
        || sddl.contains("G:")
        || sddl.contains("S:")
        || sddl.contains("NO_ACCESS_CONTROL")
    {
        return Err(invalid());
    }
    Ok(())
}

const MAX_RECOVERY_SECURITY_BYTES: usize = 128 * 1024;

fn decode_recovery_security(encoded: &str) -> io::Result<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if encoded.len() > MAX_RECOVERY_SECURITY_BYTES.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    // SECURITY_DESCRIPTOR_RELATIVE has a 20-byte header. Require
    // revision 1 and SE_SELF_RELATIVE. Only compare opaque bytes.
    if bytes.len() < 20
        || bytes.len() > MAX_RECOVERY_SECURITY_BYTES
        || bytes[0] != 1
        || bytes[3] & 0x80 == 0
    {
        return Err(invalid());
    }
    Ok(bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryTimes {
    created: u64,
    accessed: u64,
    modified: u64,
}

impl RecoveryTimes {
    fn validate(&self) -> io::Result<()> {
        // Exclude the zero and all-ones SetFileTime sentinels and values
        // outside the signed Windows timestamp range.
        if [self.created, self.accessed, self.modified]
            .iter()
            .any(|&value| value == 0 || value > i64::MAX as u64)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, PartialEq, Eq)]
enum RecoveryState {
    OriginalIntact,
    ReplacementPresent,
    NeedsReview,
}

impl RecoveryRecord {
    fn new(project: &Path, proposal: &ProposedReplacement, before: &[u8]) -> io::Result<Self> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        validate_path(&proposal.relative)?;
        if before.len() > MAX_FILE_BYTES
            || proposal.replacement.len() > MAX_FILE_BYTES
            || digest(before) != proposal.original_sha256
        {
            return Err(invalid());
        }
        Ok(Self {
            version: 1,
            project: project.to_str().ok_or_else(invalid)?.to_owned(),
            relative: proposal.relative.clone(),
            original_sha256: proposal.original_sha256,
            replacement_sha256: digest(&proposal.replacement),
            original_base64: STANDARD.encode(before),
            original_absent: false,
            replacement_absent: false,
            original_times: None,
            original_security: None,
            original_protected_dacl: None,
            created_identity: None,
            replacement_identity: None,
            replacement_directories: None,
            group: None,
            inverse_of: None,
        })
    }

    fn new_lifecycle(
        project: &Path,
        relative: &str,
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> io::Result<Self> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if before.is_none() == after.is_none()
            || before.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES)
            || after.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES)
        {
            return Err(invalid());
        }
        let record = Self {
            version: 2,
            project: project.to_str().ok_or_else(invalid)?.to_owned(),
            relative: relative.to_owned(),
            original_sha256: before.map(digest).unwrap_or([0; 32]),
            replacement_sha256: after.map(digest).unwrap_or([0; 32]),
            original_base64: before
                .map(|bytes| STANDARD.encode(bytes))
                .unwrap_or_default(),
            original_absent: before.is_none(),
            replacement_absent: after.is_none(),
            original_times: None,
            original_security: None,
            original_protected_dacl: None,
            created_identity: None,
            replacement_identity: None,
            replacement_directories: None,
            group: None,
            inverse_of: None,
        };
        record.original_state()?;
        Ok(record)
    }

    #[cfg(windows)]
    fn new_timed_deletion(
        project: &Path,
        relative: &str,
        before: &[u8],
        times: RecoveryTimes,
    ) -> io::Result<Self> {
        let mut record = Self::new_lifecycle(project, relative, Some(before), None)?;
        record.version = 3;
        record.original_times = Some(times);
        record.original_state()?;
        Ok(record)
    }

    #[cfg(windows)]
    fn new_secured_deletion(
        project: &Path,
        relative: &str,
        before: &[u8],
        times: RecoveryTimes,
        security: &[u8],
    ) -> io::Result<Self> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut record = Self::new_timed_deletion(project, relative, before, times)?;
        if security.len() > MAX_RECOVERY_SECURITY_BYTES {
            return Err(invalid());
        }
        record.version = 4;
        record.original_security = Some(STANDARD.encode(security));
        record.original_state()?;
        Ok(record)
    }

    #[cfg(windows)]
    fn new_protected_deletion(
        project: &Path,
        relative: &str,
        before: &[u8],
        times: RecoveryTimes,
        security: &[u8],
        dacl: Option<String>,
        directories: Vec<RecoveryFileIdentity>,
    ) -> io::Result<Self> {
        let mut record = Self::new_secured_deletion(project, relative, before, times, security)?;
        record.version = 9;
        record.original_protected_dacl = dacl;
        record.replacement_directories = Some(directories);
        record.original_state()?;
        Ok(record)
    }

    #[cfg(windows)]
    fn new_verified_creation(
        project: &Path,
        relative: &str,
        bytes: &[u8],
        identity: RecoveryFileIdentity,
        directories: Vec<RecoveryFileIdentity>,
    ) -> io::Result<Self> {
        let mut record = Self::new_lifecycle(project, relative, None, Some(bytes))?;
        record.version = 8;
        record.created_identity = Some(identity);
        record.replacement_directories = Some(directories);
        record.original_state()?;
        Ok(record)
    }

    #[cfg(windows)]
    fn new_verified_replacement(
        project: &Path,
        proposal: &ProposedReplacement,
        before: &[u8],
        identity: RecoveryFileIdentity,
        directories: Vec<RecoveryFileIdentity>,
    ) -> io::Result<Self> {
        let mut record = Self::new(project, proposal, before)?;
        record.version = 7;
        record.replacement_identity = Some(identity);
        record.replacement_directories = Some(directories);
        record.original_state()?;
        Ok(record)
    }

    fn original_state(&self) -> io::Result<Option<Vec<u8>>> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if !matches!(
            (self.version, self.original_absent, self.replacement_absent),
            (1, false, false)
                | (2, true, false)
                | (2, false, true)
                | (3, false, true)
                | (4, false, true)
                | (5, false, true)
                | (6, true, false)
                | (7, false, false)
                | (8, true, false)
                | (9, false, true)
        ) || matches!(self.version, 3..=5 | 9) != self.original_times.is_some()
            || matches!(self.version, 4 | 5 | 9) != self.original_security.is_some()
            || (self.version == 5 && self.original_protected_dacl.is_none())
            || (!matches!(self.version, 5 | 9) && self.original_protected_dacl.is_some())
            || matches!(self.version, 6 | 8) != self.created_identity.is_some()
            || (self.version == 7) != self.replacement_identity.is_some()
            || matches!(self.version, 7..=9) != self.replacement_directories.is_some()
            || (self.replacement_absent && self.replacement_sha256 != [0; 32])
            || self.project.is_empty()
            || self.project.len() > 131072
            || self.original_base64.len() > MAX_FILE_BYTES.div_ceil(3) * 4
        {
            return Err(invalid());
        }
        if let Some(source) = &self.inverse_of {
            if !recovery_filename(source)
                || self.group.is_some()
                || (!matches!(self.version, 7..=9) && !(self.version == 2 && self.original_absent))
            {
                return Err(invalid());
            }
        }
        if let Some(group) = &self.group {
            group.validate()?;
            if !matches!(self.version, 7..=9) && !(self.version == 2 && self.original_absent) {
                return Err(invalid());
            }
        }
        if let Some(identity) = self.created_identity {
            identity.validate()?;
        }
        if let Some(identity) = self.replacement_identity {
            identity.validate()?;
        }
        if let Some(directories) = &self.replacement_directories {
            if directories.len() != self.relative.split('/').count() || directories.len() > 256 {
                return Err(invalid());
            }
            for identity in directories {
                identity.validate()?;
            }
        }
        if let Some(times) = self.original_times {
            times.validate()?;
        }
        if let Some(security) = &self.original_security {
            let bytes = decode_recovery_security(security)?;
            // A v9 record must carry the protected DACL if its
            // native descriptor says that inheritance is disabled.
            if self.version == 9 && (bytes[3] & 0x10 != 0) != self.original_protected_dacl.is_some()
            {
                return Err(invalid());
            }
            if let Some(dacl) = &self.original_protected_dacl {
                validate_protected_dacl(dacl)?;
                if bytes[3] & 0x10 == 0 || bytes[2] & 0x04 == 0 || bytes[16..20] == [0; 4] {
                    return Err(invalid());
                }
            }
        }
        validate_path(&self.relative)?;
        if self.original_absent {
            if !self.original_base64.is_empty() || self.original_sha256 != [0; 32] {
                return Err(invalid());
            }
            return Ok(None);
        }
        let bytes = STANDARD
            .decode(&self.original_base64)
            .map_err(|_| invalid())?;
        if bytes.len() > MAX_FILE_BYTES || digest(&bytes) != self.original_sha256 {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    fn original_bytes(&self) -> io::Result<Vec<u8>> {
        self.original_state()?.ok_or_else(invalid)
    }

    fn classify(&self, current: &[u8]) -> io::Result<RecoveryState> {
        self.classify_state(Some(current))
    }

    fn classify_state(&self, current: Option<&[u8]>) -> io::Result<RecoveryState> {
        self.original_state()?;
        if current.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES) {
            return Ok(RecoveryState::NeedsReview);
        }
        let hash = current.map(digest);
        if hash == (!self.original_absent).then_some(self.original_sha256) {
            Ok(RecoveryState::OriginalIntact)
        } else if hash == (!self.replacement_absent).then_some(self.replacement_sha256) {
            Ok(RecoveryState::ReplacementPresent)
        } else {
            // A partial write and a later user edit cannot be reliably
            // distinguished. Never restore automatically in this case.
            Ok(RecoveryState::NeedsReview)
        }
    }
}

fn recovery_filename(name: &str) -> bool {
    name.strip_prefix("loors-recovery-")
        .and_then(|n| n.strip_suffix(".bin"))
        .is_some_and(|nonce| {
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

// Startup exposes counts only, never decrypted bytes or project paths.
// Incomplete inventory is explicit; it is not evidence of no records.
#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct RecoveryInventory {
    pub(crate) valid: usize,
    pub(crate) unreadable: usize,
    pub(crate) unbound: usize,
    pub(crate) creation_without_identity: usize,
    pub(crate) stored_bytes: u64,
    pub(crate) capacity_reached: bool,
    pub(crate) incomplete: bool,
}

// Detailed listing is requested explicitly, not broadcast at startup.
// The record ID is the validated journal filename, never a project path.
#[derive(Debug, serde::Serialize)]
pub(crate) struct RecoveryEntry {
    id: String,
    relative: Option<String>,
    status: &'static str,
    operation: Option<&'static str>,
    identity_bound: bool,
    has_original: bool,
    group: Option<RecoveryGroup>,
    inverse_of: Option<String>,
}

#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct RecoveryListing {
    inventory: RecoveryInventory,
    entries: Vec<RecoveryEntry>,
}

// Preflight is informational, never a capability or authorization.
// The writer must repeat all checks against live handles.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RecoveryBatchStep {
    pub(crate) id: String,
    pub(crate) relative: String,
    pub(crate) ordinal: usize,
    pub(crate) inverse: &'static str,
    pub(crate) status: &'static str,
    pub(crate) current_sha256: Option<String>,
    pub(crate) restored_sha256: Option<String>,
    inverse_record: Option<String>,
    // Bind review to all validated journal metadata, not just hashes
    // of the file endpoints displayed to the user.
    record_digest: String,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RecoveryBatchPlan {
    pub(crate) group_id: String,
    pub(crate) proposed: usize,
    pub(crate) status: &'static str,
    pub(crate) steps: Vec<RecoveryBatchStep>,
}

impl RecoveryBatchPlan {
    pub(super) fn fingerprint(&self) -> io::Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        Ok(hex::encode(digest(&bytes)))
    }
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct RecoveryBatchResult {
    status: &'static str,
    steps: Vec<RecoveryBatchStep>,
}

#[cfg(windows)]
mod journal {
    use super::*;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    pub(super) const MAX_JOURNAL_BYTES: usize = 16 * 1024 * 1024;
    pub(super) const MAX_RETAINED_RECORDS: usize = 1024;
    pub(super) const MAX_RETAINED_BYTES: u64 = 128 * 1024 * 1024;
    // Creation records contain no original bytes. Reserve a bounded
    // allowance for the final identity, path and directory chain.
    const CREATION_COMPLETION_BUDGET: u64 = 1024 * 1024;

    // A persistent lock file serializes cooperating Loors processes.
    // Never truncate it or follow a reparse point.
    pub(super) fn lock(directory: &Path) -> io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        let root = directory.canonicalize()?;
        let lock_path = root.join("recovery.lock");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&lock_path)?;
        super::source::verify_handle(&lock, &lock_path, false)?;
        Ok(lock)
    }

    fn reserve(directory: &Path, additional: u64, slots: usize) -> io::Result<std::fs::File> {
        let root = directory.canonicalize()?;
        let lock = lock(&root)?;
        check_capacity(&root, additional, slots)?;
        Ok(lock)
    }

    fn check_capacity(root: &Path, additional: u64, slots: usize) -> io::Result<()> {
        let mut count = slots;
        let mut total = additional;
        for (index, entry) in std::fs::read_dir(root)?.enumerate() {
            if index >= 2048 {
                return Err(io::Error::other("Recovery storage scan limit reached"));
            }
            let entry = entry?;
            let name = entry.file_name();
            if !name.to_str().is_some_and(recovery_filename) {
                continue;
            }
            count += 1;
            // Corrupt or inaccessible records still consume the quota.
            let metadata = std::fs::symlink_metadata(entry.path())?;
            total = total.checked_add(metadata.len()).ok_or_else(invalid)?;
            if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
                return Err(io::Error::other(
                    "Recovery storage full; review records before writing",
                ));
            }
        }
        if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
            return Err(invalid());
        }
        Ok(())
    }

    // Hold one quota lock for the entire execution, rather than
    // reacquiring it inside every inverse operation. Charge before
    // writing each journal; unused capacity is released on drop.
    pub(super) struct BatchReservation {
        _lock: std::fs::File,
        directory: PathBuf,
        remaining_bytes: u64,
        remaining_slots: usize,
        pub(super) source_id: Option<String>,
    }

    impl BatchReservation {
        pub(super) fn begin(
            directory: &Path,
            lock: std::fs::File,
            bytes: u64,
            slots: usize,
        ) -> io::Result<Self> {
            let directory = directory.canonicalize()?;
            check_capacity(&directory, bytes, slots)?;
            Ok(Self {
                _lock: lock,
                directory,
                remaining_bytes: bytes,
                remaining_slots: slots,
                source_id: None,
            })
        }

        fn charge(&mut self, directory: &Path, bytes: u64, slots: usize) -> io::Result<()> {
            if directory != self.directory
                || bytes > self.remaining_bytes
                || slots > self.remaining_slots
            {
                return Err(io::Error::other("Batch recovery reservation exhausted"));
            }
            self.remaining_bytes -= bytes;
            self.remaining_slots -= slots;
            Ok(())
        }
    }

    fn transform(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
        if bytes.is_empty() || bytes.len() > MAX_JOURNAL_BYTES {
            return Err(invalid());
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
        // No machine-wide flag: protection is scoped to the current
        // Windows user. No UI prompts and no plaintext fallback.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input_blob,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input_blob,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if output.pbData.is_null()
            || output.cbData == 0
            || output.cbData as usize > MAX_JOURNAL_BYTES
        {
            if !output.pbData.is_null() {
                unsafe {
                    LocalFree(output.pbData.cast());
                }
            }
            return Err(invalid());
        }
        let result = unsafe {
            let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            bytes
        };
        Ok(result)
    }

    fn encode(record: &RecoveryRecord) -> io::Result<Vec<u8>> {
        record.original_state()?;
        let payload = serde_json::to_vec(record).map_err(|_| invalid())?;
        transform(&payload, true)
    }

    pub(super) fn persist(directory: &Path, record: &RecoveryRecord) -> io::Result<PathBuf> {
        let encrypted = encode(record)?;
        let _reservation = reserve(directory, encrypted.len() as u64, 1)?;
        persist_reserved(directory, &encrypted)
    }

    pub(super) fn persist_with_batch(
        directory: &Path,
        record: &RecoveryRecord,
        batch: Option<&mut BatchReservation>,
    ) -> io::Result<PathBuf> {
        if let Some(batch) = batch {
            let encrypted = encode(record)?;
            batch.charge(directory, encrypted.len() as u64, 1)?;
            persist_reserved(directory, &encrypted)
        } else {
            persist(directory, record)
        }
    }

    pub(super) struct CreationReservation {
        _lock: Option<std::fs::File>,
        pub(super) pending: PathBuf,
        directory: PathBuf,
        completion_started: bool,
    }

    impl CreationReservation {
        pub(super) fn begin(directory: &Path, record: &RecoveryRecord) -> io::Result<Self> {
            Self::begin_with_batch(directory, record, None)
        }

        pub(super) fn begin_with_batch(
            directory: &Path,
            record: &RecoveryRecord,
            batch: Option<&mut BatchReservation>,
        ) -> io::Result<Self> {
            if record.version != 2 || !record.original_absent {
                return Err(invalid());
            }
            let directory = directory.canonicalize()?;
            let encrypted = encode(record)?;
            let budget = (encrypted.len() as u64)
                .checked_add(CREATION_COMPLETION_BUDGET)
                .ok_or_else(invalid)?;
            let lock = if let Some(batch) = batch {
                batch.charge(&directory, budget, 2)?;
                None
            } else {
                Some(reserve(&directory, budget, 2)?)
            };
            let pending = persist_reserved(&directory, &encrypted)?;
            Ok(Self {
                _lock: lock,
                pending,
                directory,
                completion_started: false,
            })
        }

        // Single-use publication; retain the lock through cleanup.
        pub(super) fn complete(&mut self, record: &RecoveryRecord) -> io::Result<PathBuf> {
            if self.completion_started || record.version != 8 {
                return Err(invalid());
            }
            self.completion_started = true;
            let encrypted = encode(record)?;
            if encrypted.len() as u64 > CREATION_COMPLETION_BUDGET {
                return Err(invalid());
            }
            persist_reserved(&self.directory, &encrypted)
        }
    }

    fn persist_reserved(directory: &Path, encrypted: &[u8]) -> io::Result<PathBuf> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        plain_directory(directory)?;
        let directory = directory.canonicalize()?;
        let _directory = super::source::open_checked(&directory, true)?;
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Cannot generate recovery journal name"))?;
        let path = directory.join(format!("loors-recovery-{}.bin", hex::encode(nonce)));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .access_mode(0x80000000 | 0x40000000 | 0x00010000)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        if let Err(error) =
            super::source::write_verified(&mut file, &path, encrypted, MAX_JOURNAL_BYTES)
        {
            // Publication failed before any project write was allowed.
            if super::source::remove_new_file(&file, &path).is_err() {
                return Err(io::Error::other(
                    "Journal publication and cleanup failed; recovery review required",
                ));
            }
            return Err(error);
        }
        Ok(path)
    }

    pub(super) fn decode(encrypted: &[u8]) -> io::Result<RecoveryRecord> {
        let payload = transform(encrypted, false)?;
        let record: RecoveryRecord = serde_json::from_slice(&payload).map_err(|_| invalid())?;
        record.original_state()?;
        Ok(record)
    }
}

#[cfg(windows)]
mod source {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Component, PathBuf, Prefix};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    fn final_path(file: &File) -> io::Result<PathBuf> {
        // Fixed bound covers the maximum supported Windows path.
        let mut buffer = vec![0u16; 32768];
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length as usize >= buffer.len() {
            return Err(invalid());
        }
        Ok(PathBuf::from(std::ffi::OsString::from_wide(
            &buffer[..length as usize],
        )))
    }

    pub(super) fn open_checked(path: &Path, directory: bool) -> io::Result<File> {
        // Do not follow a reparse point at the final component; deny
        // concurrent write/delete opens while these handles are held.
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(
                FILE_FLAG_OPEN_REPARSE_POINT
                    | if directory {
                        FILE_FLAG_BACKUP_SEMANTICS
                    } else {
                        0
                    },
            )
            .open(path)?;
        verify_handle(&file, path, directory)?;
        Ok(file)
    }

    pub(super) fn verify_handle(file: &File, path: &Path, directory: bool) -> io::Result<()> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
            || (!directory && info.nNumberOfLinks != 1)
        {
            return Err(invalid());
        }
        // Compare the opened object, not a second path lookup. Exact
        // spelling is intentionally conservative on case-sensitive NTFS.
        if final_path(file)?.as_os_str() != path.as_os_str() {
            return Err(invalid());
        }
        Ok(())
    }

    // Use the same exclusive handle for writing, syncing and readback.
    pub(super) fn write_verified(
        file: &mut File,
        path: &Path,
        bytes: &[u8],
        limit: usize,
    ) -> io::Result<()> {
        if bytes.len() > limit {
            return Err(invalid());
        }
        verify_handle(file, path, false)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()?;
        if file.metadata()?.len() != bytes.len() as u64 {
            return Err(io::Error::other("Written file length did not match"));
        }
        file.seek(SeekFrom::Start(0))?;
        let mut buffer = [0u8; 8192];
        for chunk in bytes.chunks(8192) {
            file.read_exact(&mut buffer[..chunk.len()])?;
            if &buffer[..chunk.len()] != chunk {
                return Err(io::Error::other("Written file content did not match"));
            }
        }
        if file.read(&mut buffer[..1])? != 0 {
            return Err(invalid());
        }
        verify_handle(file, path, false)?;
        Ok(())
    }

    fn mark_deleted(file: &File) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        };
        let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&mut disposition as *mut FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn remove_new_file(file: &File, path: &Path) -> io::Result<()> {
        verify_handle(file, path, false)?;
        mark_deleted(file)
    }

    // Internal primitive only. The caller must obtain explicit approval
    // for this exact replacement. Never expose it as a sandbox operation.
    // In-place writes preserve the verified handle and prevent a
    // check/rename race, but are NOT crash-atomic. Keep disabled until
    // recovery review and the approval workflow are implemented.
    // recovery_directory must come from trusted application state, never
    // a sandbox request. It must exist outside the project.
    pub(in super::super) fn apply_approved_replacement(
        trusted_project: &Path,
        recovery_directory: &Path,
        original: &ApprovedSnapshot,
        proposal: &ProposedReplacement,
    ) -> io::Result<Option<PathBuf>> {
        apply_pinned_replacement(
            trusted_project,
            None,
            recovery_directory,
            original,
            proposal,
        )
    }

    pub(in super::super) fn apply_pinned_replacement(
        trusted_project: &Path,
        pinned_root: Option<&File>,
        recovery_directory: &Path,
        original: &ApprovedSnapshot,
        proposal: &ProposedReplacement,
    ) -> io::Result<Option<PathBuf>> {
        apply_bound_replacement(
            trusted_project,
            pinned_root,
            recovery_directory,
            original,
            proposal,
            None,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_bound_replacement(
        trusted_project: &Path,
        pinned_root: Option<&File>,
        recovery_directory: &Path,
        original: &ApprovedSnapshot,
        proposal: &ProposedReplacement,
        expected: Option<&RecoveryRecord>,
        group: Option<&RecoveryGroup>,
        batch: Option<&mut journal::BatchReservation>,
        approved: Option<&LifecycleBinding>,
    ) -> io::Result<Option<PathBuf>> {
        verify_originals(std::slice::from_ref(proposal), original)?;
        let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let recovery = recovery_directory.canonicalize()?;
        if recovery.starts_with(&root)
            || root.starts_with(&recovery)
            || !matches!(recovery.components().next(),
                    Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        // Verify the journal directory before writing into it and
        // retain its handle without delete sharing for the transaction.
        let _recovery = open_checked(&recovery, true)?;
        let _root = open_checked(&root, true)?;
        if let Some(pinned) = pinned_root {
            verify_handle(pinned, &root, true)?;
            fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok((
                    info.dwVolumeSerialNumber,
                    info.nFileIndexHigh,
                    info.nFileIndexLow,
                ))
            }
            if identity(pinned)? != identity(&_root)? {
                return Err(invalid());
            }
        }
        let mut path = root.clone();
        let mut parents = Vec::new();
        let mut parts = proposal.relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                parents.push(open_checked(&path, true)?);
            }
        }

        let directories = directory_identities(&_root, &parents)?;
        if approved.is_some_and(|binding| binding.directories != directories) {
            return Err(io::Error::other("Approved project directories changed"));
        }
        if let Some(record) = expected {
            if record.replacement_directories.as_deref() != Some(directories.as_slice()) {
                return Err(io::Error::other(
                    "Recovery project directory identity changed",
                ));
            }
        }

        // Do not truncate on open. Hold a single non-sharing handle
        // throughout verification, writing, syncing and any rollback.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        verify_handle(&file, &path, false)?;
        let identity = recovery_file_identity(&file)?;
        if approved.is_some_and(|binding| binding.identity != Some(identity)) {
            return Err(io::Error::other("Approved project file identity changed"));
        }
        if let Some(record) = expected {
            if record.replacement_identity != Some(identity) {
                return Err(io::Error::other("Recovery file identity changed"));
            }
        }
        if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
            return Err(invalid());
        }
        let mut before = Vec::new();
        (&mut file)
            .take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut before)?;
        if before.len() > MAX_FILE_BYTES {
            return Err(invalid());
        }
        if digest(&before) != proposal.original_sha256 {
            return Err(io::Error::other(
                "Original project file changed since approval",
            ));
        }
        // Revalidate the live handle just before mutating it.
        verify_handle(&file, &path, false)?;
        if before == proposal.replacement {
            return Ok(None);
        }

        // A recovery record is mandatory and must reach sync_all
        // before the original file can be mutated.
        let mut record = RecoveryRecord::new_verified_replacement(
            &root,
            proposal,
            &before,
            identity,
            directories,
        )?;
        record.group = group.cloned();
        record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
        let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
        verify_handle(&file, &path, false)?;

        if let Err(error) = write_verified(&mut file, &path, &proposal.replacement, MAX_FILE_BYTES)
        {
            if write_verified(&mut file, &path, &before, MAX_FILE_BYTES).is_err() {
                return Err(io::Error::other(
                    "Project write and rollback could not be verified; manual recovery required",
                ));
            }
            // Retain the journal even when the original bytes were restored.
            return Err(error);
        }
        Ok(Some(journal_path))
    }

    fn recovery_times(info: &BY_HANDLE_FILE_INFORMATION) -> io::Result<RecoveryTimes> {
        use windows_sys::Win32::Foundation::FILETIME;
        let convert =
            |time: FILETIME| ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
        let times = RecoveryTimes {
            created: convert(info.ftCreationTime),
            accessed: convert(info.ftLastAccessTime),
            modified: convert(info.ftLastWriteTime),
        };
        times.validate()?;
        Ok(times)
    }

    pub(super) fn restore_times(file: &File, times: RecoveryTimes) -> io::Result<()> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;
        times.validate()?;
        let convert = |value: u64| FILETIME {
            dwLowDateTime: value as u32,
            dwHighDateTime: (value >> 32) as u32,
        };
        let (created, accessed, modified) = (
            convert(times.created),
            convert(times.accessed),
            convert(times.modified),
        );
        if unsafe { SetFileTime(file.as_raw_handle(), &created, &accessed, &modified) } == 0 {
            return Err(io::Error::last_os_error());
        }
        file.sync_all()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if recovery_times(&info)? != times {
            return Err(io::Error::other(
                "Restored file timestamps could not be verified",
            ));
        }
        Ok(())
    }

    // Query by handle, not by pathname. The ordinary access-control
    // descriptor includes owner, group, DACL, integrity label, resource
    // attributes and central access policy. Audit SACLs require a
    // separate privilege and are not backed up by this implementation.
    pub(super) fn recovery_security(file: &File) -> io::Result<Vec<u8>> {
        recovery_security_with_dacl(file, false).map(|(bytes, _)| bytes)
    }

    fn recovery_security_with_dacl(
        file: &File,
        capture_dacl: bool,
    ) -> io::Result<(Vec<u8>, Option<String>)> {
        use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
        use windows_sys::Win32::Security::{GetKernelObjectSecurity, IsValidSecurityDescriptor};
        const QUERY: u32 = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x40;
        let mut needed = 0u32;
        let result = unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                QUERY,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if result != 0 {
            return Err(invalid());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        if needed < 20 || needed as usize > MAX_RECOVERY_SECURITY_BYTES {
            return Err(invalid());
        }
        // Use an aligned, zeroed buffer for the native descriptor.
        let mut buffer = vec![0u32; (needed as usize).div_ceil(4)];
        let capacity = (buffer.len() * 4) as u32;
        if unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                QUERY,
                buffer.as_mut_ptr().cast(),
                capacity,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if needed < 20 || needed > capacity {
            return Err(invalid());
        }
        // Validate only the aligned native output, never a descriptor
        // reconstructed from the encrypted journal.
        if unsafe { IsValidSecurityDescriptor(buffer.as_mut_ptr().cast()) } == 0 {
            return Err(invalid());
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), needed as usize) }
                .to_vec();
        if bytes[0] != 1 || bytes[3] & 0x80 == 0 {
            return Err(invalid());
        }
        let dacl = if capture_dacl && bytes[3] & 0x10 != 0 {
            if bytes[2] & 0x04 == 0 || bytes[16..20] == [0; 4] {
                return Err(invalid());
            }
            // Convert only a live OS-generated descriptor in its
            // aligned buffer; never invoke this API on journal bytes.
            use windows_sys::Win32::Foundation::LocalFree;
            use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
            let mut raw = std::ptr::null_mut();
            let mut len = 0u32;
            if unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    buffer.as_mut_ptr().cast(),
                    1,
                    0x04,
                    &mut raw,
                    &mut len,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let result = if raw.is_null() || len == 0 || len as usize > MAX_RECOVERY_SECURITY_BYTES
            {
                Err(invalid())
            } else {
                let wide = unsafe { std::slice::from_raw_parts(raw, len as usize) };
                // The reported length may include one or more terminators.
                let wide = &wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())];
                String::from_utf16(wide).map_err(|_| invalid())
            };
            if !raw.is_null() {
                unsafe {
                    LocalFree(raw.cast());
                }
            }
            let value = result?;
            validate_protected_dacl(&value)?;
            Some(value)
        } else {
            None
        };
        Ok((bytes, dacl))
    }

    // Supply the protected DACL at CREATE_NEW, rather than rewriting the
    // access controls of an existing path. The native SDDL parser owns
    // the descriptor allocation; no raw journal bytes reach native code.
    pub(super) fn create_with_protected_dacl(path: &Path, sddl: &str) -> io::Result<File> {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        use windows_sys::Win32::Security::{
            GetSecurityDescriptorLength, IsValidSecurityDescriptor, PSECURITY_DESCRIPTOR,
            SECURITY_ATTRIBUTES,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
        };
        validate_protected_dacl(sddl)?;
        let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if descriptor.is_null() {
            return Err(invalid());
        }
        // The parser, not the journal's string filter, is authoritative.
        // Only a self-relative, protected, non-null discretionary ACL
        // with no owner, primary group or system ACL may reach CreateFileW.
        let descriptor_valid = unsafe {
            if IsValidSecurityDescriptor(descriptor) == 0 {
                false
            } else {
                let len = GetSecurityDescriptorLength(descriptor) as usize;
                if !(20..=MAX_RECOVERY_SECURITY_BYTES).contains(&len) {
                    false
                } else {
                    let bytes = std::slice::from_raw_parts(descriptor.cast::<u8>(), len);
                    bytes[0] == 1
                        && bytes[3] & 0x90 == 0x90
                        && bytes[2] & 0x14 == 0x04
                        && bytes[4..16] == [0; 12]
                        && bytes[16..20] != [0; 4]
                }
            }
        };
        if !descriptor_valid {
            unsafe {
                LocalFree(descriptor.cast());
            }
            return Err(invalid());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                0x80000000 | 0x40000000 | 0x00010000,
                0,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        let result = if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_handle(handle) })
        };
        unsafe {
            LocalFree(descriptor.cast());
        }
        result
    }

    pub(super) fn verify_recovery_security(file: &File, expected: &[u8]) -> io::Result<()> {
        // Byte equality is intentionally conservative. An equivalent
        // descriptor with a different layout may require manual recovery.
        if recovery_security(file)? != expected {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Restored file access controls differ; manual recovery required",
            ));
        }
        Ok(())
    }

    fn recovery_file_identity(file: &File) -> io::Result<RecoveryFileIdentity> {
        use windows_sys::Win32::Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
        };
        let mut identity: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut identity as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let identity = RecoveryFileIdentity {
            volume: identity.VolumeSerialNumber,
            file_id: identity.FileId.Identifier,
            created: ((info.ftCreationTime.dwHighDateTime as u64) << 32)
                | info.ftCreationTime.dwLowDateTime as u64,
        };
        identity.validate()?;
        Ok(identity)
    }

    pub(super) fn directory_identities(
        root: &File,
        parents: &[File],
    ) -> io::Result<Vec<RecoveryFileIdentity>> {
        if parents.len() >= 256 {
            return Err(invalid());
        }
        std::iter::once(root)
            .chain(parents.iter())
            .map(recovery_file_identity)
            .collect()
    }

    // Pin every approved directory and compare the actual objects,
    // not just their path names. Keep the handles through confirmation.
    fn pin_recovery_directories(
        root: &Path,
        record: &RecoveryRecord,
    ) -> io::Result<(File, Vec<File>, PathBuf)> {
        let pinned = open_checked(root, true)?;
        let mut path = root.to_path_buf();
        let mut parents = Vec::new();
        let mut parts = record.relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                parents.push(open_checked(&path, true)?);
            }
        }
        if record.replacement_directories.as_deref()
            != Some(directory_identities(&pinned, &parents)?.as_slice())
        {
            return Err(io::Error::other("Recovery directory identity changed"));
        }
        Ok((pinned, parents, path))
    }

    fn verify_creation_identity(file: &File, expected: RecoveryFileIdentity) -> io::Result<()> {
        if recovery_file_identity(file)? != expected {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "File identity changed; refusing to undo creation",
            ));
        }
        Ok(())
    }

    fn creation_identity_matches(path: &Path, record: &RecoveryRecord) -> bool {
        record.created_identity.is_some_and(|identity| {
            open_checked(path, false)
                .and_then(|file| verify_creation_identity(&file, identity))
                .is_ok()
        })
    }

    // Internal lifecycle writer. Never expose a filesystem path or
    // a caller-provided approval flag over IPC. The caller must present
    // the operation and full original/replacement content for approval.
    pub(in super::super) fn apply_lifecycle(
        trusted_project: &Path,
        pinned_root: &File,
        recovery_directory: &Path,
        original: &LifecycleSnapshot,
        change: &LifecycleChange,
    ) -> io::Result<PathBuf> {
        apply_grouped_lifecycle(
            trusted_project,
            pinned_root,
            recovery_directory,
            original,
            change,
            None,
        )
    }

    pub(in super::super) fn apply_grouped_lifecycle(
        trusted_project: &Path,
        pinned_root: &File,
        recovery_directory: &Path,
        original: &LifecycleSnapshot,
        change: &LifecycleChange,
        group: Option<&RecoveryGroup>,
    ) -> io::Result<PathBuf> {
        apply_lifecycle_with_metadata(
            trusted_project,
            pinned_root,
            recovery_directory,
            original,
            change,
            None,
            None,
            None,
            None,
            None,
            group,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_lifecycle_with_metadata(
        trusted_project: &Path,
        pinned_root: &File,
        recovery_directory: &Path,
        original: &LifecycleSnapshot,
        change: &LifecycleChange,
        times: Option<RecoveryTimes>,
        security: Option<&[u8]>,
        protected_dacl: Option<&str>,
        expected_identity: Option<RecoveryFileIdentity>,
        expected_directories: Option<&[RecoveryFileIdentity]>,
        group: Option<&RecoveryGroup>,
        batch: Option<&mut journal::BatchReservation>,
    ) -> io::Result<PathBuf> {
        use windows_sys::Win32::Storage::FileSystem::{
            FileStreamInfo, GetFileInformationByHandleEx,
        };
        if let Some(times) = times {
            times.validate()?;
            if !matches!(change, LifecycleChange::Create { .. }) {
                return Err(invalid());
            }
        }
        if security.is_some()
            && (times.is_none() || !matches!(change, LifecycleChange::Create { .. }))
        {
            return Err(invalid());
        }
        if let Some(dacl) = protected_dacl {
            if security.is_none() {
                return Err(invalid());
            }
            validate_protected_dacl(dacl)?;
        }
        if let Some(identity) = expected_identity {
            identity.validate()?;
            if !matches!(change, LifecycleChange::Delete { .. }) {
                return Err(invalid());
            }
        }
        original.validate()?;
        let relative = match change {
            LifecycleChange::Create { relative, .. }
            | LifecycleChange::Replace { relative, .. }
            | LifecycleChange::Delete { relative, .. } => relative,
        };
        validate_path(relative)?;
        let before = original
            .entries
            .iter()
            .find(|(name, _)| name == relative)
            .ok_or_else(invalid)?
            .1
            .as_deref();
        let binding = original.bindings.get(relative).ok_or_else(invalid)?;
        if binding.identity.is_some() != before.is_some() {
            return Err(invalid());
        }
        if let LifecycleChange::Replace {
            original_sha256,
            bytes,
            ..
        } = change
        {
            let before = before.ok_or_else(invalid)?;
            let snapshot = ApprovedSnapshot {
                files: vec![(relative.clone(), before.to_vec())],
            };
            let replacement = ProposedReplacement {
                relative: relative.clone(),
                original_sha256: *original_sha256,
                replacement: bytes.clone(),
            };
            return apply_bound_replacement(
                trusted_project,
                Some(pinned_root),
                recovery_directory,
                &snapshot,
                &replacement,
                None,
                group,
                batch,
                Some(binding),
            )?
            .ok_or_else(invalid);
        }

        let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        let recovery = recovery_directory.canonicalize()?;
        let local = |path: &Path| {
            matches!(path.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        };
        if !local(&root)
            || !local(&recovery)
            || root.starts_with(&recovery)
            || recovery.starts_with(&root)
        {
            return Err(invalid());
        }
        let _recovery = open_checked(&recovery, true)?;
        let _root = open_checked(&root, true)?;
        verify_handle(pinned_root, &root, true)?;
        let identity = |file: &File| -> io::Result<(u32, u32, u32)> {
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((
                info.dwVolumeSerialNumber,
                info.nFileIndexHigh,
                info.nFileIndexLow,
            ))
        };
        if identity(pinned_root)? != identity(&_root)? {
            return Err(invalid());
        }
        let mut path = root.clone();
        let mut parents = Vec::new();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                parents.push(open_checked(&path, true)?);
            }
        }

        let directories = directory_identities(&_root, &parents)?;
        if binding.directories != directories {
            return Err(io::Error::other("Approved project directories changed"));
        }
        if let Some(expected) = expected_directories {
            if expected != directories.as_slice() {
                return Err(io::Error::other("Recovery directory identity changed"));
            }
        }

        match change {
            LifecycleChange::Create { bytes, .. } => {
                if before.is_some() || bytes.len() > MAX_FILE_BYTES {
                    return Err(invalid());
                }
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.raw_os_error() == Some(2) => (),
                    Err(error) => return Err(error),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "Creation destination already exists",
                        ))
                    }
                }
                // Journal before creating the final name. If another
                // process wins CREATE_NEW, leave its file untouched.
                let mut record = RecoveryRecord::new_lifecycle(&root, relative, None, Some(bytes))?;
                record.group = group.cloned();
                record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
                let mut reservation =
                    journal::CreationReservation::begin_with_batch(&recovery, &record, batch)?;
                let pending_path = reservation.pending.clone();
                let mut file = if let Some(dacl) = protected_dacl {
                    create_with_protected_dacl(&path, dacl)?
                } else {
                    OpenOptions::new()
                        .write(true)
                        .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                        .share_mode(0)
                        .create_new(true)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(&path)?
                };
                let result = (|| -> io::Result<PathBuf> {
                    verify_handle(&file, &path, false)?;
                    // Never write recovered plaintext into an object
                    // whose inherited access controls differ. The newly
                    // created empty object is removed by handle on error.
                    if let Some(expected) = security {
                        verify_recovery_security(&file, expected)?;
                    }
                    write_verified(&mut file, &path, bytes, MAX_FILE_BYTES)?;
                    // Apply timestamps last, after all content verification reads.
                    if let Some(times) = times {
                        restore_times(&file, times)?;
                    }
                    if let Some(expected) = security {
                        verify_recovery_security(&file, expected)?;
                    }
                    // A pending record cannot authorize deletion. Publish
                    // the identity-bound record while the exact file is
                    // still open exclusively, only after successful write.
                    let mut completed = RecoveryRecord::new_verified_creation(
                        &root,
                        relative,
                        bytes,
                        recovery_file_identity(&file)?,
                        directories.clone(),
                    )?;
                    completed.group = group.cloned();
                    completed.inverse_of = record.inverse_of.clone();
                    reservation.complete(&completed)
                })();
                let journal_path = match result {
                    Ok(path) => path,
                    Err(error) => {
                        // Only delete the newly created object, by handle.
                        // A failed cleanup leaves an encrypted journal.
                        if remove_new_file(&file, &path).is_err() {
                            return Err(io::Error::other(
                                "Creation and cleanup failed; manual review required",
                            ));
                        }
                        return Err(error);
                    }
                };
                // Retire only this verified, superseded pending record.
                // A cleanup failure is harmless: it remains non-actionable.
                if let Some(id) = pending_path.file_name().and_then(|name| name.to_str()) {
                    if let Ok((_, _directory, pending, stored)) =
                        open_recovery_record(&recovery, id, true)
                    {
                        if stored.version == 2
                            && stored.original_absent
                            && stored.project == record.project
                            && stored.relative == record.relative
                            && stored.replacement_sha256 == record.replacement_sha256
                            && stored.group == record.group
                            && stored.inverse_of == record.inverse_of
                        {
                            let _ = mark_deleted(&pending);
                        }
                    }
                }
                drop(file);
                drop(reservation);
                Ok(journal_path)
            }
            LifecycleChange::Delete {
                original_sha256, ..
            } => {
                let before = before.ok_or_else(invalid)?;
                if digest(before) != *original_sha256 {
                    return Err(invalid());
                }
                let mut file = OpenOptions::new()
                    .access_mode(0x80000000 | 0x00010000)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)?;
                verify_handle(&file, &path, false)?;
                if recovery_file_identity(&file).ok() != binding.identity {
                    return Err(io::Error::other("Approved project file identity changed"));
                }
                if let Some(identity) = expected_identity {
                    verify_creation_identity(&file, identity)?;
                }
                // Content-only recovery cannot restore alternate data
                // streams or special file attributes. Reject these
                // instead of silently deleting unbacked-up data.
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if info.dwFileAttributes & !(0x20 | 0x80) != 0 {
                    return Err(invalid());
                }
                // FILE_STREAM_INFO: NextEntryOffset, StreamNameLength,
                // two LARGE_INTEGERs, followed by a UTF-16 stream name.
                // Accept exactly the unnamed data stream. A failed
                // query, unsupported filesystem or larger list is denied.
                let mut streams = [0u64; 8192];
                if unsafe {
                    GetFileInformationByHandleEx(
                        file.as_raw_handle(),
                        FileStreamInfo,
                        streams.as_mut_ptr().cast(),
                        std::mem::size_of_val(&streams) as u32,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                let raw = unsafe {
                    std::slice::from_raw_parts(
                        streams.as_ptr().cast::<u8>(),
                        std::mem::size_of_val(&streams),
                    )
                };
                let next = u32::from_le_bytes(raw[..4].try_into().unwrap());
                let name_len = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
                let default_name: Vec<u8> = "::$DATA"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect();
                if next != 0
                    || name_len != default_name.len()
                    || raw[24..24 + default_name.len()] != default_name
                {
                    return Err(invalid());
                }
                if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
                    return Err(invalid());
                }
                let mut current = Vec::new();
                (&mut file)
                    .take((MAX_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut current)?;
                if current != before {
                    return Err(io::Error::other("Original file changed since approval"));
                }
                let (security, protected_dacl) = recovery_security_with_dacl(&file, true)?;
                let mut record = RecoveryRecord::new_protected_deletion(
                    &root,
                    relative,
                    &current,
                    recovery_times(&info)?,
                    &security,
                    protected_dacl,
                    directories,
                )?;
                record.group = group.cloned();
                record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
                let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
                verify_handle(&file, &path, false)?;
                verify_recovery_security(&file, &security)?;
                if let Some(identity) = expected_identity {
                    verify_creation_identity(&file, identity)?;
                }
                mark_deleted(&file)?;
                drop(file);
                Ok(journal_path)
            }
            LifecycleChange::Replace { .. } => Err(invalid()),
        }
    }

    pub(in super::super) fn recovery_listing(directory: &Path) -> io::Result<RecoveryListing> {
        const MAX_ENTRIES: usize = 2048;
        const MAX_SCAN_BYTES: u64 = 128 * 1024 * 1024;
        let root = match directory.canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A dangling junction is not the same as a missing folder.
                return match std::fs::symlink_metadata(directory) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        Ok(RecoveryListing::default())
                    }
                    _ => Err(invalid()),
                };
            }
            Err(error) => return Err(error),
        };
        plain_directory(directory)?;
        if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let _root = open_checked(&root, true)?;
        let mut inventory = RecoveryInventory::default();
        let mut entries = Vec::new();
        let mut remaining = MAX_SCAN_BYTES;
        for (index, entry) in std::fs::read_dir(&root)?.enumerate() {
            if index >= MAX_ENTRIES {
                inventory.incomplete = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    inventory.incomplete = true;
                    continue;
                }
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !recovery_filename(name) {
                continue;
            }
            match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) => {
                    inventory.stored_bytes = inventory.stored_bytes.saturating_add(metadata.len())
                }
                Err(_) => inventory.incomplete = true,
            }
            let result = (|| -> io::Result<RecoveryRecord> {
                // Reparse points, hard links and conflicting opens are
                // rejected by the same handle checks as project files.
                let file = open_checked(&root.join(name), false)?;
                let length = file.metadata()?.len();
                if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
                    return Err(invalid());
                }
                if length > remaining {
                    inventory.incomplete = true;
                    return Err(invalid());
                }
                // Charge the budget before reading or decrypting.
                remaining -= length;
                let mut encrypted = Vec::new();
                file.take(length + 1).read_to_end(&mut encrypted)?;
                if encrypted.len() as u64 != length {
                    return Err(invalid());
                }
                journal::decode(&encrypted)
            })();
            match result {
                Ok(record) => {
                    inventory.valid += 1;
                    let identity_bound = record.replacement_directories.is_some();
                    if !identity_bound {
                        inventory.unbound += 1;
                    }
                    if record.original_absent && record.created_identity.is_none() {
                        inventory.creation_without_identity += 1;
                    }
                    let operation = if record.original_absent {
                        "create"
                    } else if record.replacement_absent {
                        "delete"
                    } else {
                        "replace"
                    };
                    entries.push(RecoveryEntry {
                        id: name.to_owned(),
                        relative: Some(record.relative),
                        status: "unverified",
                        operation: Some(operation),
                        identity_bound,
                        has_original: !record.original_absent,
                        group: record.group,
                        inverse_of: record.inverse_of,
                    });
                }
                Err(_) => {
                    inventory.unreadable += 1;
                    entries.push(RecoveryEntry {
                        id: name.to_owned(),
                        relative: None,
                        status: "unreadable",
                        operation: None,
                        identity_bound: false,
                        has_original: false,
                        group: None,
                        inverse_of: None,
                    });
                }
            }
            if remaining == 0 {
                inventory.incomplete = true;
                break;
            }
        }
        inventory.capacity_reached = entries.len() >= journal::MAX_RETAINED_RECORDS
            || inventory.stored_bytes >= journal::MAX_RETAINED_BYTES;
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(RecoveryListing { inventory, entries })
    }

    // Open a bounded journal by validated ID and keep its handle alive
    // throughout the operation. Do not follow paths from its payload.
    fn open_recovery_record(
        directory: &Path,
        id: &str,
        for_delete: bool,
    ) -> io::Result<(PathBuf, File, File, RecoveryRecord)> {
        if !recovery_filename(id) {
            return Err(invalid());
        }
        plain_directory(directory)?;
        let recovery = directory.canonicalize()?;
        if !matches!(recovery.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let directory_handle = open_checked(&recovery, true)?;
        let path = recovery.join(id);
        let mut file = if for_delete {
            // GENERIC_READ | DELETE; no concurrent opens. Deletion is
            // requested only after explicit native confirmation.
            let file = OpenOptions::new()
                .access_mode(0x80000000 | 0x00010000)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            verify_handle(&file, &path, false)?;
            file
        } else {
            open_checked(&path, false)?
        };
        let length = file.metadata()?.len();
        if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
            return Err(invalid());
        }
        let mut encrypted = Vec::new();
        (&mut file).take(length + 1).read_to_end(&mut encrypted)?;
        if encrypted.len() as u64 != length {
            return Err(invalid());
        }
        let record = journal::decode(&encrypted)?;
        Ok((recovery, directory_handle, file, record))
    }

    // Only a complete, unambiguous group is eligible for a full
    // reversal. Gaps may mean rejected proposals, discarded journals
    // or failed writes. Never silently treat them as completed work.
    pub(in super::super) fn preflight_recovery_batch(
        directory: &Path,
        group_id: &str,
        selected_project: &Path,
    ) -> io::Result<RecoveryBatchPlan> {
        if group_id.len() != 32
            || !group_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !selected_project.is_absolute()
        {
            return Err(invalid());
        }
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        plain_directory(directory)?;
        let recovery = directory.canonicalize()?;
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        let _project = open_checked(&root, true)?;
        let _recovery = open_checked(&recovery, true)?;
        // Serialize against cooperating journal writers during discovery.
        // No project files are created, modified or deleted.
        let _lock = journal::lock(&recovery)?;
        preflight_locked(&recovery, group_id, &root)
    }

    fn preflight_locked(
        recovery: &Path,
        group_id: &str,
        root: &Path,
    ) -> io::Result<RecoveryBatchPlan> {
        let mut plan = RecoveryBatchPlan {
            group_id: group_id.to_owned(),
            proposed: 0,
            status: "unavailable",
            steps: Vec::new(),
        };
        let listing = recovery_listing(recovery)?;
        if listing.inventory.incomplete || listing.inventory.unreadable != 0 {
            plan.status = "incomplete_inventory";
            return Ok(plan);
        }
        let mut inverses: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for entry in &listing.entries {
            if let Some(source) = &entry.inverse_of {
                inverses
                    .entry(source.clone())
                    .or_default()
                    .push(entry.id.clone());
            }
        }
        let mut entries: Vec<_> = listing
            .entries
            .into_iter()
            .filter(|entry| {
                entry
                    .group
                    .as_ref()
                    .is_some_and(|group| group.id == group_id)
            })
            .collect();
        if entries.is_empty() {
            return Ok(plan);
        }
        plan.proposed = entries[0].group.as_ref().ok_or_else(invalid)?.proposed;
        entries.sort_by_key(|entry| {
            std::cmp::Reverse(entry.group.as_ref().map_or(0, |group| group.ordinal))
        });
        let mut ordinals = std::collections::HashSet::new();
        let mut paths = std::collections::HashSet::new();
        let mut journal_handles = Vec::new();
        let mut directory_handles = Vec::new();
        let mut blocked = false;
        for entry in entries {
            let (_, directory_handle, journal_handle, record) =
                open_recovery_record(recovery, &entry.id, false)?;
            let group = record.group.as_ref().ok_or_else(invalid)?;
            if entry.group.as_ref() != Some(group)
                || group.id != group_id
                || group.proposed != plan.proposed
                || !ordinals.insert(group.ordinal)
                || !paths.insert(path_key(&record.relative))
            {
                plan.status = "ambiguous_group";
                plan.steps.clear();
                return Ok(plan);
            }
            // Refuse to inspect any recorded project other than the
            // one explicitly selected by the user.
            if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                plan.status = "project_mismatch";
                plan.steps.clear();
                return Ok(plan);
            }
            let inverse = if record.original_absent {
                "delete"
            } else if record.replacement_absent {
                "create"
            } else {
                "replace"
            };
            let mut status = match pin_recovery_directories(root, &record) {
                Ok((pinned, parents, _)) => {
                    directory_handles.push(pinned);
                    directory_handles.extend(parents);
                    inspect_recovery(recovery, &entry.id, root)?
                }
                Err(_) => "needs_review",
            };
            let mut inverse_record = None;
            if let Some(ids) = inverses.get(&entry.id) {
                // Duplicate, provisional or inconsistent inverse
                // records are ambiguous; never replay their source.
                if ids.len() == 1
                    && status == "original_intact"
                    && verify_completed_inverse(recovery, root, &entry.id, &record, &ids[0])?
                {
                    status = "already_restored";
                    inverse_record = Some(ids[0].clone());
                    let (_, directory, journal, _) =
                        open_recovery_record(recovery, &ids[0], false)?;
                    journal_handles.push((directory, journal));
                } else {
                    status = "needs_review";
                }
            }
            if !matches!(status, "replacement_present" | "already_restored") {
                blocked = true;
            }
            let record_digest =
                hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?));
            plan.steps.push(RecoveryBatchStep {
                id: entry.id,
                relative: record.relative,
                ordinal: group.ordinal,
                inverse,
                status,
                current_sha256: (!record.replacement_absent)
                    .then(|| hex::encode(record.replacement_sha256)),
                restored_sha256: (!record.original_absent)
                    .then(|| hex::encode(record.original_sha256)),
                inverse_record,
                record_digest,
            });
            journal_handles.push((directory_handle, journal_handle));
        }
        plan.status = if ordinals.len() != plan.proposed {
            "incomplete_group"
        } else if blocked {
            "needs_review"
        } else if plan
            .steps
            .iter()
            .all(|step| step.status == "already_restored")
        {
            "already_restored"
        } else {
            "ready_for_recheck"
        };
        Ok(plan)
    }

    // Require a uniquely linked inverse with reversed endpoints,
    // identical project/directory bindings and a verified live result.
    // This establishes a safe skip, not proof of who performed a write.
    fn verify_completed_inverse(
        recovery: &Path,
        root: &Path,
        source_id: &str,
        source: &RecoveryRecord,
        inverse_id: &str,
    ) -> io::Result<bool> {
        let (_, _directory, _journal, inverse) = open_recovery_record(recovery, inverse_id, false)?;
        if inverse.inverse_of.as_deref() != Some(source_id)
            || inverse.group.is_some()
            || !matches!((source.version, inverse.version), (7, 7) | (8, 9) | (9, 8))
            || source.project != inverse.project
            || source.relative != inverse.relative
            || source.replacement_directories != inverse.replacement_directories
            || source.original_absent != inverse.replacement_absent
            || source.replacement_absent != inverse.original_absent
            || source.original_sha256 != inverse.replacement_sha256
            || source.replacement_sha256 != inverse.original_sha256
            || (source.version == 7 && source.replacement_identity != inverse.replacement_identity)
        {
            return Ok(false);
        }
        if inspect_recovery(recovery, inverse_id, root)? != "replacement_present" {
            return Ok(false);
        }
        if source.version == 9 {
            let (_pinned, _parents, path) = pin_recovery_directories(root, source)?;
            let file = open_checked(&path, false)?;
            if recovery_file_identity(&file).ok() != inverse.created_identity {
                return Ok(false);
            }
            let security = source
                .original_security
                .as_deref()
                .ok_or_else(invalid)
                .and_then(decode_recovery_security)?;
            if recovery_security(&file)? != security {
                return Ok(false);
            }
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let actual = recovery_times(&info)?;
            let expected = source.original_times.ok_or_else(invalid)?;
            if actual.created != expected.created || actual.modified != expected.modified {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Trusted internal entry point only. Approval covers the exact
    // ordered plan and its endpoint hashes. No atomicity is promised.
    pub(in super::super) fn execute_recovery_batch(
        directory: &Path,
        group_id: &str,
        selected_project: &Path,
        expected_fingerprint: Option<&str>,
        confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
    ) -> io::Result<RecoveryBatchResult> {
        let plan = preflight_recovery_batch(directory, group_id, selected_project)?;
        if let Some(expected) = expected_fingerprint {
            if plan.fingerprint()? != expected {
                return Ok(RecoveryBatchResult {
                    status: "plan_changed",
                    steps: plan.steps,
                });
            }
        }
        if plan.status != "ready_for_recheck" {
            return Ok(RecoveryBatchResult {
                status: plan.status,
                steps: plan.steps,
            });
        }
        if !confirm(&plan) {
            return Ok(RecoveryBatchResult {
                status: "cancelled",
                steps: plan.steps,
            });
        }
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        plain_directory(directory)?;
        let recovery = directory.canonicalize()?;
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        let _project = open_checked(&root, true)?;
        let _recovery = open_checked(&recovery, true)?;
        let lock = journal::lock(&recovery)?;
        let checked = preflight_locked(&recovery, group_id, &root)?;
        if checked != plan {
            return Ok(RecoveryBatchResult {
                status: "plan_changed",
                steps: checked.steps,
            });
        }
        // Pin all source journals and parent chains before mutation.
        // Reserve a conservative upper allowance based on live sizes;
        // the actual encrypted bytes are charged by the writer.
        let mut journals = Vec::new();
        let mut directories = Vec::new();
        let mut bytes = 0u64;
        let mut slots = 0usize;
        for step in &plan.steps {
            let (_, directory_handle, journal_handle, record) =
                open_recovery_record(&recovery, &step.id, false)?;
            let group = record.group.as_ref().ok_or_else(invalid)?;
            let inverse = if record.original_absent {
                "delete"
            } else if record.replacement_absent {
                "create"
            } else {
                "replace"
            };
            if group.id != group_id
                || group.ordinal != step.ordinal
                || group.proposed != plan.proposed
                || record.relative != step.relative
                || inverse != step.inverse
                || root.as_os_str() != std::ffi::OsStr::new(&record.project)
                || (!record.replacement_absent).then(|| hex::encode(record.replacement_sha256))
                    != step.current_sha256
                || (!record.original_absent).then(|| hex::encode(record.original_sha256))
                    != step.restored_sha256
                || hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?))
                    != step.record_digest
            {
                return Err(invalid());
            }
            let (pinned, parents, path) = pin_recovery_directories(&root, &record)?;
            directories.push(pinned);
            directories.extend(parents);
            if step.status == "already_restored" {
                let inverse_id = step.inverse_record.as_deref().ok_or_else(invalid)?;
                let (_, inverse_dir, inverse_file, _) =
                    open_recovery_record(&recovery, inverse_id, false)?;
                if !verify_completed_inverse(&recovery, &root, &step.id, &record, inverse_id)? {
                    return Ok(RecoveryBatchResult {
                        status: "plan_changed",
                        steps: Vec::new(),
                    });
                }
                journals.push((inverse_dir, inverse_file));
                journals.push((directory_handle, journal_handle));
                continue;
            }
            let allowance = if inverse == "create" {
                slots += 2;
                2 * 1024 * 1024
            } else {
                slots += 1;
                let file = open_checked(&path, false)?;
                let length = file.metadata()?.len();
                if length > MAX_FILE_BYTES as u64 {
                    return Err(invalid());
                }
                let overhead = 512 * 1024
                    + (record.project.len() as u64) * 6
                    + if inverse == "delete" { 1024 * 1024 } else { 0 };
                (length.div_ceil(3) * 4 + overhead).min(journal::MAX_JOURNAL_BYTES as u64)
            };
            bytes = bytes.checked_add(allowance).ok_or_else(invalid)?;
            journals.push((directory_handle, journal_handle));
        }
        let mut reservation = match journal::BatchReservation::begin(&recovery, lock, bytes, slots)
        {
            Ok(reservation) => reservation,
            Err(_) => {
                return Ok(RecoveryBatchResult {
                    status: "capacity_unavailable",
                    steps: plan.steps,
                })
            }
        };
        // Check every member again immediately before the first write.
        // Each individual writer repeats its own exclusive-handle
        // verification. Later concurrent edits may still stop a batch.
        if preflight_locked(&recovery, group_id, &root)? != plan {
            return Ok(RecoveryBatchResult {
                status: "plan_changed",
                steps: plan.steps,
            });
        }
        let mut steps = plan.steps;
        let mut stopped = false;
        let mut restored = 0usize;
        for step in &mut steps {
            if step.status == "already_restored" {
                restored += 1;
                continue;
            }
            if stopped {
                step.status = "not_attempted";
                continue;
            }
            reservation.source_id = Some(step.id.clone());
            let expected_path = root.join(&step.relative);
            let result = restore_any_reserved(
                &recovery,
                &step.id,
                &root,
                |path, operation, before, after| {
                    path == expected_path
                        && operation == step.inverse
                        && before.map(|bytes| hex::encode(digest(bytes))) == step.current_sha256
                        && after.map(|bytes| hex::encode(digest(bytes))) == step.restored_sha256
                },
                Some(&mut reservation),
            );
            step.status = match result {
                Ok("restored") => {
                    restored += 1;
                    "restored"
                }
                Ok(status) => {
                    stopped = true;
                    status
                }
                Err(_) => {
                    stopped = true;
                    "unverified_failure"
                }
            };
        }
        // Never attempt an automatic compensating write: that could
        // overwrite edits made after an earlier inverse completed.
        Ok(RecoveryBatchResult {
            status: if !stopped {
                "restored"
            } else if restored == 0 {
                "stopped"
            } else {
                "partial"
            },
            steps,
        })
    }

    // Inspect only a single journal and only the explicitly selected
    // project. Never resolve a project path supplied by a journal.
    pub(in super::super) fn inspect_recovery(
        directory: &Path,
        id: &str,
        selected_project: &Path,
    ) -> io::Result<&'static str> {
        if !selected_project.is_absolute() {
            return Err(invalid());
        }
        let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        // Exact matching is conservative; a moved project or different
        // spelling requires review rather than guessing its location.
        if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
            return Ok("project_mismatch");
        }
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        let snapshot = match read_lifecycle_root(
            &root,
            &[record.relative.as_str()],
            record.original_absent || record.replacement_absent,
        ) {
            Ok(snapshot) => snapshot,
            Err(_) => return Ok("unavailable"),
        };
        let current = snapshot.entries.first().ok_or_else(invalid)?;
        let binding = snapshot
            .bindings
            .get(&record.relative)
            .ok_or_else(invalid)?;
        if let Some(directories) = &record.replacement_directories {
            if binding.directories != *directories {
                return Ok("needs_review");
            }
            if record.version == 7 && binding.identity != record.replacement_identity {
                return Ok("needs_review");
            }
        }
        match record.classify_state(current.1.as_deref())? {
            RecoveryState::OriginalIntact => Ok("original_intact"),
            RecoveryState::ReplacementPresent if record.replacement_directories.is_none() => {
                Ok("needs_review")
            }
            RecoveryState::ReplacementPresent
                if record.original_absent && binding.identity != record.created_identity =>
            {
                Ok("needs_review")
            }
            RecoveryState::ReplacementPresent => Ok("replacement_present"),
            RecoveryState::NeedsReview => Ok("needs_review"),
        }
    }

    // Only undo a known completed replacement. Unknown current content
    // might be a later user edit; never overwrite it via this operation.
    pub(in super::super) fn restore_recovery(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        restore_replacement_with_review(
            directory,
            id,
            selected_project,
            |path, _, _, _| confirm(path),
            None,
        )
    }

    // Dispatch from the authenticated record, never a renderer-supplied
    // operation. Pin the journal throughout dispatch and confirmation.
    pub(in super::super) fn restore_any_recovery(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<&'static str> {
        restore_any_reserved(directory, id, selected_project, confirm, None)
    }

    fn restore_any_reserved(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        batch: Option<&mut journal::BatchReservation>,
    ) -> io::Result<&'static str> {
        let (_directory_path, _directory, _journal, record) =
            open_recovery_record(directory, id, false)?;
        if record.original_absent || record.replacement_absent {
            restore_lifecycle_reserved(directory, id, selected_project, confirm, batch)
        } else {
            restore_replacement_with_review(directory, id, selected_project, confirm, batch)
        }
    }

    fn restore_replacement_with_review(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        batch: Option<&mut journal::BatchReservation>,
    ) -> io::Result<&'static str> {
        if !selected_project.is_absolute() {
            return Err(invalid());
        }
        let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
            return Ok("project_mismatch");
        }
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        if record.version == 1 {
            return Ok("needs_review");
        }
        if record.version != 7 {
            return Ok("unavailable");
        }
        let (pinned, _parents, path) = match pin_recovery_directories(&root, &record) {
            Ok(handles) => handles,
            Err(_) => return Ok("needs_review"),
        };
        if open_checked(&path, false)
            .and_then(|file| recovery_file_identity(&file))
            .ok()
            != record.replacement_identity
        {
            return Ok("needs_review");
        }
        let snapshot = match read_verified_root(&root, &[record.relative.as_str()]) {
            Ok(snapshot) => snapshot,
            Err(_) => return Ok("unavailable"),
        };
        let current = &snapshot.files.first().ok_or_else(invalid)?.1;
        match record.classify(current)? {
            RecoveryState::OriginalIntact => return Ok("original_intact"),
            RecoveryState::NeedsReview => return Ok("needs_review"),
            RecoveryState::ReplacementPresent => (),
        }
        let proposal = ProposedReplacement {
            relative: record.relative.clone(),
            original_sha256: record.replacement_sha256,
            replacement: record.original_bytes()?,
        };
        if !confirm(&path, "replace", Some(current), Some(&proposal.replacement)) {
            return Ok("cancelled");
        }
        // Reuse the exclusive-handle writer. It rechecks the exact
        // pre-confirmation hash and persists a new encrypted undo record
        // before mutation, including for interrupted recovery writes.
        apply_bound_replacement(
            &root,
            Some(&pinned),
            &recovery,
            &snapshot,
            &proposal,
            Some(&record),
            None,
            batch,
            None,
        )?;
        Ok("restored")
    }

    // Lifecycle recovery is deliberately separate from the legacy IPC
    // restore path. A trusted reviewer must approve the exact inverse
    // operation, including the bytes to create or remove.
    pub(in super::super) fn restore_lifecycle_recovery(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<&'static str> {
        restore_lifecycle_reserved(directory, id, selected_project, confirm, None)
    }

    fn restore_lifecycle_reserved(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        batch: Option<&mut journal::BatchReservation>,
    ) -> io::Result<&'static str> {
        if !selected_project.is_absolute() {
            return Err(invalid());
        }
        let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
        if !matches!(record.version, 2..=6 | 8 | 9) {
            return Ok("unavailable");
        }
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
            return Ok("project_mismatch");
        }
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        // Legacy journals lack a verified directory chain. Keep them
        // available for inspection/export, never automatic mutation.
        if record.replacement_directories.is_none() {
            return Ok("needs_review");
        }
        let (pinned_root, parents, path) = match pin_recovery_directories(&root, &record) {
            Ok(handles) => handles,
            Err(_) => return Ok("needs_review"),
        };
        let snapshot = match read_lifecycle_root(&root, &[record.relative.as_str()], true) {
            Ok(snapshot) => snapshot,
            Err(_) => return Ok("unavailable"),
        };
        let current = snapshot.state(&record.relative).ok_or_else(invalid)?;
        match record.classify_state(current)? {
            RecoveryState::OriginalIntact => return Ok("original_intact"),
            RecoveryState::NeedsReview => return Ok("needs_review"),
            RecoveryState::ReplacementPresent => (),
        }
        // Legacy or interrupted creation records lack proof of object
        // identity. Never authorize a destructive inverse from them.
        if record.original_absent && !creation_identity_matches(&path, &record) {
            return Ok("needs_review");
        }
        let original = record.original_state()?;
        let operation = if record.original_absent {
            "delete"
        } else {
            "create"
        };
        if !confirm(&path, operation, current, original.as_deref()) {
            return Ok("cancelled");
        }
        let change = if record.original_absent {
            LifecycleChange::Delete {
                relative: record.relative.clone(),
                original_sha256: record.replacement_sha256,
            }
        } else {
            LifecycleChange::Create {
                relative: record.relative.clone(),
                bytes: original.ok_or_else(invalid)?,
            }
        };
        // The same writer used for forward operations rechecks the
        // approved snapshot under exclusive handles (or CREATE_NEW),
        // rejects unsupported metadata on deletion, and persists the
        // inverse journal before mutation. Keep the original journal too.
        let security = record
            .original_security
            .as_deref()
            .map(decode_recovery_security)
            .transpose()?;
        apply_lifecycle_with_metadata(
            &root,
            &pinned_root,
            &recovery,
            &snapshot,
            &change,
            record.original_times,
            security.as_deref(),
            record.original_protected_dacl.as_deref(),
            record.created_identity,
            record.replacement_directories.as_deref(),
            None,
            batch,
        )?;
        drop(parents);
        Ok("restored")
    }

    // Delete only the verified journal object, never a project file.
    // The live project file remains open without write/delete sharing
    // until deletion is marked on the original journal handle.
    pub(in super::super) fn discard_recovery(
        directory: &Path,
        id: &str,
        selected_project: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        if !selected_project.is_absolute() {
            return Err(invalid());
        }
        // All discard operations share the same nonblocking journal
        // lock as writers and batch execution. Acquire it before the
        // exclusive journal handle to avoid inverted lock ordering.
        plain_directory(directory)?;
        let recovery_root = directory.canonicalize()?;
        let _recovery_root = open_checked(&recovery_root, true)?;
        let _lock = journal::lock(&recovery_root)?;
        let (recovery, _directory, journal_file, record) =
            open_recovery_record(&recovery_root, id, true)?;
        // A legacy or pending creation contains no original bytes and
        // cannot authorize mutation. It can be explicitly discarded.
        let unbound_creation = record.original_absent && record.replacement_directories.is_none();
        if !unbound_creation && !matches!(record.version, 1 | 7 | 8 | 9) {
            return Ok("unavailable");
        }
        let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
            return Ok("project_mismatch");
        }
        if root.starts_with(&recovery) || recovery.starts_with(&root) {
            return Err(invalid());
        }
        let _root = open_checked(&root, true)?;
        if unbound_creation {
            // The shared journal lock is already held. No project
            // file is opened or changed.
            if !confirm(&root.join(&record.relative)) {
                return Ok("cancelled");
            }
            verify_handle(&journal_file, &recovery.join(id), false)?;
            mark_deleted(&journal_file)?;
            drop(journal_file);
            return Ok("discarded");
        }
        let mut path = root.clone();
        let mut parents = Vec::new();
        let mut parts = record.relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                parents.push(open_checked(&path, true)?);
            }
        }
        if record.replacement_directories.is_some()
            && record.replacement_directories.as_deref()
                != Some(directory_identities(&_root, &parents)?.as_slice())
        {
            return Ok("needs_review");
        }
        // Only a missing final component is absence. A dangling
        // reparse point or an inaccessible path must not qualify.
        let absent = || -> io::Result<bool> {
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.raw_os_error() == Some(2) => Ok(true),
                Err(error) => Err(error),
                Ok(_) => Ok(false),
            }
        };
        let mut target = match open_checked(&path, false) {
            Ok(file) => Some(file),
            Err(error) if record.version == 8 && error.raw_os_error() == Some(2) && absent()? => {
                None
            }
            Err(_) => return Ok("unavailable"),
        };
        let read_current = |file: &mut File| -> io::Result<Vec<u8>> {
            file.seek(SeekFrom::Start(0))?;
            let mut bytes = Vec::new();
            file.take((MAX_FILE_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(invalid());
            }
            Ok(bytes)
        };
        let check_target = |file: &File| -> io::Result<bool> {
            if let Some(identity) = record.replacement_identity.or(record.created_identity) {
                if recovery_file_identity(file)? != identity {
                    return Ok(false);
                }
            }
            if record.version == 9 {
                // A deletion journal may hold the only copy of the
                // original. Require matching access controls and stable
                // timestamps as well as restored content. Last-access
                // time can legitimately change when reading the file.
                let security = record
                    .original_security
                    .as_deref()
                    .ok_or_else(invalid)
                    .and_then(decode_recovery_security)?;
                if recovery_security(file)? != security {
                    return Ok(false);
                }
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                let actual = recovery_times(&info)?;
                let saved = record.original_times.ok_or_else(invalid)?;
                if actual.created != saved.created || actual.modified != saved.modified {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let current = if let Some(file) = target.as_mut() {
            if !check_target(file)? {
                return Ok("needs_review");
            }
            Some(read_current(file)?)
        } else {
            None
        };
        let state = record.classify_state(current.as_deref())?;
        if state == RecoveryState::NeedsReview
            || (record.version == 9 && state != RecoveryState::OriginalIntact)
        {
            return Ok("needs_review");
        }
        if !confirm(&path) {
            return Ok("cancelled");
        }
        if let Some(file) = target.as_mut() {
            verify_handle(file, &path, false)?;
            if Some(read_current(file)?) != current || !check_target(file)? {
                return Ok("needs_review");
            }
        } else if !absent()? {
            // There is no file to pin, so never delete a project object
            // here. An intervening creation keeps the journal instead.
            return Ok("needs_review");
        }
        verify_handle(&journal_file, &recovery.join(id), false)?;
        mark_deleted(&journal_file)?;
        drop(journal_file);
        Ok("discarded")
    }

    // Export the original bytes into a NEW, inertly named file in a
    // directory explicitly selected by the user. Do not open the project,
    // alter its files, or delete the recovery record.
    pub(in super::super) fn export_recovery(
        directory: &Path,
        id: &str,
        selected_destination: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        if !selected_destination.is_absolute() {
            return Err(invalid());
        }
        let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
        plain_directory(selected_destination)?;
        let destination = selected_destination.canonicalize()?;
        if !matches!(destination.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            || destination.starts_with(&recovery)
            || destination.starts_with(Path::new(&record.project))
        {
            return Err(invalid());
        }
        let _destination = open_checked(&destination, true)?;
        let Some(bytes) = record.original_state()? else {
            return Ok("unavailable");
        };
        // No extension or path from the backed-up file is used. Even
        // executable backups are exported with a non-executable suffix.
        let nonce = id
            .strip_prefix("loors-recovery-")
            .and_then(|n| n.strip_suffix(".bin"))
            .ok_or_else(invalid)?;
        let target = destination.join(format!("loors-recovered-{nonce}.bin"));
        if !confirm(&target) {
            return Ok("cancelled");
        }
        verify_handle(&_destination, &destination, true)?;
        // CREATE_NEW is atomic with respect to existence. No overwrite,
        // even if another process creates the name during confirmation.
        let mut file = OpenOptions::new()
            .write(true)
            .access_mode(0x80000000 | 0x40000000 | 0x00010000)
            .share_mode(0)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&target)?;
        if let Err(error) = write_verified(&mut file, &target, &bytes, MAX_FILE_BYTES) {
            if remove_new_file(&file, &target).is_err() {
                return Err(io::Error::other(
                    "Export and cleanup failed; inspect destination and retained journal",
                ));
            }
            return Err(error);
        }
        Ok("exported")
    }

    pub(in super::super) fn read_approved(
        trusted_project: &Path,
        names: &[&str],
    ) -> io::Result<ApprovedSnapshot> {
        // Bound allocations before constructing the manifest.
        if names.len() > MAX_FILES {
            return Err(invalid());
        }
        // Validate every name and collision before touching the filesystem.
        let manifest: Vec<_> = names
            .iter()
            .map(|&relative| ApprovedFile {
                relative,
                bytes: &[],
            })
            .collect();
        validate(&manifest)?;
        let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
        super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        read_verified_root(&root, names)
    }

    // Private sandbox roots do not pass project authorization; this
    // entry point accepts only a previously recorded trusted root.
    pub(in super::super) fn read_verified_root(
        root: &Path,
        names: &[&str],
    ) -> io::Result<ApprovedSnapshot> {
        let snapshot = read_lifecycle_root(root, names, false)?;
        let files = snapshot
            .entries
            .into_iter()
            .map(|(name, bytes)| bytes.map(|bytes| (name, bytes)).ok_or_else(invalid))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(ApprovedSnapshot { files })
    }

    // Only a missing final component is a valid absent state. All
    // ancestors must exist and remain verified; directory deletion,
    // access errors, aliasing and reparse points fail closed.
    pub(in super::super) fn read_lifecycle_root(
        root: &Path,
        names: &[&str],
        allow_absent: bool,
    ) -> io::Result<LifecycleSnapshot> {
        if names.len() > MAX_FILES {
            return Err(invalid());
        }
        let manifest: Vec<_> = names
            .iter()
            .map(|&relative| ApprovedFile {
                relative,
                bytes: &[],
            })
            .collect();
        validate(&manifest)?;
        // Require a verbatim DOS drive path; reject UNC/device prefixes.
        // A drive letter alone is not proof of a local physical volume.
        if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        // Keep each directory in the path open without delete sharing
        // while reading. The trusted root must not be a mutable alias.
        let _root_handle = open_checked(root, true)?;
        let mut entries = Vec::with_capacity(names.len());
        let mut bindings = HashMap::with_capacity(names.len());
        let mut remaining = MAX_TOTAL_BYTES;
        for &relative in names {
            let mut path = root.to_path_buf();
            let mut parents = Vec::new();
            let mut parts = relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    parents.push(open_checked(&path, true)?);
                }
            }
            let directories = directory_identities(&_root_handle, &parents)?;
            let file = match open_checked(&path, false) {
                Ok(file) => file,
                Err(error) if allow_absent && error.raw_os_error() == Some(2) => {
                    // ERROR_FILE_NOT_FOUND is distinct from PATH_NOT_FOUND.
                    // A second non-following metadata lookup must agree.
                    match std::fs::symlink_metadata(&path) {
                        Err(check) if check.raw_os_error() == Some(2) => (),
                        Err(check) => return Err(check),
                        Ok(_) => return Err(invalid()),
                    }
                    entries.push((relative.to_owned(), None));
                    bindings.insert(
                        relative.to_owned(),
                        LifecycleBinding {
                            directories,
                            identity: None,
                        },
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            let identity = recovery_file_identity(&file)?;
            let cap = remaining.min(MAX_FILE_BYTES);
            if file.metadata()?.len() > cap as u64 {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            file.take((cap + 1) as u64).read_to_end(&mut bytes)?;
            if bytes.len() > cap {
                return Err(invalid());
            }
            remaining -= bytes.len();
            entries.push((relative.to_owned(), Some(bytes)));
            bindings.insert(
                relative.to_owned(),
                LifecycleBinding {
                    directories,
                    identity: Some(identity),
                },
            );
            // Keep ancestor handles alive until the read is complete.
            drop(parents);
        }
        Ok(LifecycleSnapshot { entries, bindings })
    }
}

#[cfg(all(windows, test))]
pub(super) use source::{apply_approved_replacement, apply_lifecycle, read_approved};
#[cfg(windows)]
pub(super) use source::{
    apply_grouped_lifecycle, apply_pinned_replacement, read_lifecycle_root, read_verified_root,
};

#[cfg(windows)]
pub(crate) fn list_recovery(directory: &Path) -> RecoveryListing {
    source::recovery_listing(directory).unwrap_or_else(|_| RecoveryListing {
        inventory: RecoveryInventory {
            incomplete: true,
            ..RecoveryInventory::default()
        },
        entries: Vec::new(),
    })
}

#[cfg(windows)]
pub(crate) fn scan_recovery(directory: &Path) -> RecoveryInventory {
    list_recovery(directory).inventory
}

#[cfg(windows)]
pub(crate) fn inspect(directory: &Path, id: &str, project: &Path) -> io::Result<&'static str> {
    source::inspect_recovery(directory, id, project)
}

#[cfg(windows)]
pub(crate) fn valid_id(id: &str) -> bool {
    recovery_filename(id)
}

#[cfg(windows)]
pub(super) fn verify_native_handle(
    file: &std::fs::File,
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    source::verify_handle(file, path, directory)
}

#[cfg(windows)]
pub(super) fn open_native_directory(path: &Path) -> io::Result<std::fs::File> {
    plain_directory(path)?;
    source::open_checked(path, true)
}

// Native read-only operations use the same manifest and handle checks
// as the AppContainer broker. No script is interpreted or executed.
#[cfg(windows)]
fn readonly_root(project: &Path) -> io::Result<std::path::PathBuf> {
    use std::path::{Component, Prefix};
    let root = super::authorize_workspace(project).map_err(|_| invalid())?;
    super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if !matches!(root.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    Ok(root)
}

#[cfg(windows)]
fn readonly_relative(requested: &Path, allow_root: bool) -> io::Result<String> {
    use std::path::Component;
    let mut parts = Vec::new();
    for part in requested.components() {
        match part {
            Component::CurDir => (),
            Component::Normal(name) => parts.push(name.to_str().ok_or_else(invalid)?),
            _ => return Err(invalid()),
        }
    }
    let relative = parts.join("/");
    if relative.is_empty() && allow_root {
        return Ok(relative);
    }
    validate_path(&relative)?;
    Ok(relative)
}

#[cfg(windows)]
pub(super) fn readonly_text(project: &Path, requested: &Path, limit: u64) -> io::Result<String> {
    use std::io::Read;
    let root = readonly_root(project)?;
    let relative = readonly_relative(requested, false)?;
    let mut handles = vec![open_native_directory(&root)?];
    let mut target = root.clone();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        target.push(part);
        if parts.peek().is_some() {
            handles.push(source::open_checked(&target, true)?);
        }
    }
    let file = source::open_checked(&target, false)?;
    let limit = limit.min(MAX_FILE_BYTES as u64);
    if file.metadata()?.len() > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return Err(invalid());
    }
    String::from_utf8(bytes).map_err(|_| invalid())
}

#[cfg(windows)]
pub(super) fn readonly_list(
    project: &Path,
    requested: &Path,
    recursive: bool,
    limit: usize,
) -> io::Result<(Vec<String>, bool)> {
    let root = readonly_root(project)?;
    let relative = readonly_relative(requested, true)?;
    let mut handles = vec![open_native_directory(&root)?];
    let mut directory = root.clone();
    if !relative.is_empty() {
        for part in relative.split('/') {
            directory.push(part);
            handles.push(source::open_checked(&directory, true)?);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn walk(
        directory: &Path,
        prefix: &str,
        relative: &str,
        recursive: bool,
        depth: usize,
        limit: usize,
        scanned: &mut usize,
        names: &mut Vec<String>,
        partial: &mut bool,
    ) -> io::Result<()> {
        let pinned = source::open_checked(directory, true)?;
        for entry in std::fs::read_dir(directory)? {
            if *scanned >= 8192 || names.len() >= limit {
                *partial = true;
                break;
            }
            *scanned += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    *partial = true;
                    continue;
                }
            };
            let filename = entry.file_name();
            let Some(name) = filename.to_str() else {
                *partial = true;
                continue;
            };
            let full = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            if validate_path(&full).is_err() {
                continue;
            }
            let display = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let target = directory.join(name);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => {
                    *partial = true;
                    continue;
                }
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let Ok(_child) = source::open_checked(&target, true) else {
                    *partial = true;
                    continue;
                };
                if recursive {
                    if super::super::IGNORED_DIRS
                        .iter()
                        .any(|ignored| name.eq_ignore_ascii_case(ignored))
                    {
                        continue;
                    }
                    if depth >= 8 {
                        *partial = true;
                        continue;
                    }
                    if walk(
                        &target,
                        &display,
                        &full,
                        recursive,
                        depth + 1,
                        limit,
                        scanned,
                        names,
                        partial,
                    )
                    .is_err()
                    {
                        *partial = true;
                    }
                } else {
                    names.push(format!("{display}/"));
                }
            } else if kind.is_file() {
                // Verify the exact opened path and reject hard links.
                if source::open_checked(&target, false).is_ok() {
                    names.push(display);
                } else {
                    *partial = true;
                }
            }
        }
        source::verify_handle(&pinned, directory, true)?;
        Ok(())
    }
    let mut names = Vec::new();
    let mut scanned = 0;
    let mut partial = false;
    walk(
        &directory,
        "",
        &relative,
        recursive,
        0,
        limit.min(1500),
        &mut scanned,
        &mut names,
        &mut partial,
    )?;
    names.sort();
    Ok((names, partial))
}

// Only the fixed application recovery directory is created. Keep the
// verified ancestors open until journaling and the file write finish.
#[cfg(windows)]
pub(super) fn prepare_recovery_directory(
    base: &Path,
    project: &Path,
) -> io::Result<(std::path::PathBuf, Vec<std::fs::File>)> {
    use std::path::{Component, Prefix};
    let base = base.canonicalize()?;
    if !matches!(base.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let desired = base.join("loors").join("appcontainer-recovery");
    if base.starts_with(project) || desired.starts_with(project) || project.starts_with(&desired) {
        return Err(invalid());
    }
    let mut handles = vec![open_native_directory(&base)?];
    let mut path = base;
    for component in ["loors", "appcontainer-recovery"] {
        path.push(component);
        if path.starts_with(project) {
            return Err(invalid());
        }
        match std::fs::create_dir(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        handles.push(open_native_directory(&path)?);
    }
    Ok((path, handles))
}

#[cfg(windows)]
pub(crate) fn restore(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::restore_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn preflight_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
) -> io::Result<RecoveryBatchPlan> {
    source::preflight_recovery_batch(directory, group_id, project)
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn execute_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> io::Result<RecoveryBatchResult> {
    source::execute_recovery_batch(directory, group_id, project, None, confirm)
}

#[cfg(windows)]
pub(crate) fn execute_reviewed_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
    expected_fingerprint: &str,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> io::Result<RecoveryBatchResult> {
    source::execute_recovery_batch(
        directory,
        group_id,
        project,
        Some(expected_fingerprint),
        confirm,
    )
}

#[cfg(windows)]
pub(crate) fn restore_any(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    source::restore_any_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn restore_lifecycle(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    source::restore_lifecycle_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn discard(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::discard_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn export(
    directory: &Path,
    id: &str,
    destination: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::export_recovery(directory, id, destination, confirm)
}

// The root must be a fresh, private, OS-provisioned directory owned by
// this launch, before any sandbox child starts. Do not use this routine
// on a live or attacker-writable directory.
pub(super) fn stage(root: &Path, files: &[ApprovedFile<'_>]) -> io::Result<()> {
    validate(files)?;
    plain_directory(root)?;
    if std::fs::read_dir(root)?.next().is_some() {
        return Err(invalid());
    }
    for file in files {
        let mut components = file.relative.split('/').peekable();
        let mut target = root.to_path_buf();
        while let Some(component) = components.next() {
            target.push(component);
            if components.peek().is_some() {
                match std::fs::create_dir(&target) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                plain_directory(&target)?;
            } else {
                // Never overwrite or follow a pre-existing target.
                let mut output = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)?;
                output.write_all(file.bytes)?;
            }
        }
    }
    Ok(())
}

// Prepare parent directories in the PRIVATE workspace only. A path
// approved as absent must remain absent at launch; never create a
// placeholder file that changes its lifecycle semantics.
pub(super) fn stage_lifecycle(root: &Path, snapshot: &LifecycleSnapshot) -> io::Result<()> {
    snapshot.validate()?;
    let present: Vec<_> = snapshot
        .entries
        .iter()
        .filter_map(|(relative, bytes)| {
            bytes.as_ref().map(|bytes| ApprovedFile { relative, bytes })
        })
        .collect();
    stage(root, &present)?;
    for (relative, state) in &snapshot.entries {
        if state.is_some() {
            continue;
        }
        let mut path = root.to_path_buf();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                match std::fs::create_dir(&path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                plain_directory(&path)?;
            } else {
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                    Ok(_) => return Err(invalid()),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Native snapshots may pin files and directories without delete
    // sharing. Windows then refuses the substitution outright, which is a
    // stronger guarantee than detecting it afterwards.
    #[cfg(windows)]
    fn substitution_blocked(result: io::Result<()>) -> bool {
        match result {
            Ok(()) => false,
            Err(error) if error.raw_os_error() == Some(32) => true,
            Err(error) => panic!("unexpected substitution failure: {error}"),
        }
    }

    #[test]
    fn lifecycle_distinguishes_empty_creation_deletion_and_replacement() {
        let original = LifecycleSnapshot {
            bindings: HashMap::new(),
            entries: vec![
                ("a.txt".into(), None),
                ("b.txt".into(), Some(Vec::new())),
                ("c.txt".into(), Some(b"old".to_vec())),
                ("d.txt".into(), None),
            ],
        };
        let after = LifecycleSnapshot {
            bindings: HashMap::new(),
            entries: vec![
                ("a.txt".into(), Some(Vec::new())),
                ("b.txt".into(), None),
                ("c.txt".into(), Some(b"new".to_vec())),
                ("d.txt".into(), None),
            ],
        };
        let encoded = after.encode().unwrap();
        let decoded = LifecycleSnapshot::decode(&encoded).unwrap();
        assert_eq!(
            original.changes(decoded).unwrap(),
            vec![
                LifecycleChange::Create {
                    relative: "a.txt".into(),
                    bytes: Vec::new()
                },
                LifecycleChange::Delete {
                    relative: "b.txt".into(),
                    original_sha256: digest(b"")
                },
                LifecycleChange::Replace {
                    relative: "c.txt".into(),
                    original_sha256: digest(b"old"),
                    bytes: b"new".to_vec()
                },
            ]
        );
        for len in 0..encoded.len() {
            assert!(LifecycleSnapshot::decode(&encoded[..len]).is_err());
        }
    }

    #[test]
    fn lifecycle_rejects_missing_unapproved_and_case_aliased_paths() {
        let original = LifecycleSnapshot {
            bindings: HashMap::new(),
            entries: vec![
                ("src/a.txt".into(), Some(b"old".to_vec())),
                ("src/b.txt".into(), None),
            ],
        };
        for entries in [
            vec![("src/b.txt".into(), None)],
            vec![("src/a.txt".into(), None), ("src/new.txt".into(), None)],
            vec![("src/A.txt".into(), None), ("src/b.txt".into(), None)],
            vec![
                ("src/a.txt".into(), None),
                ("src/A.txt".into(), Some(Vec::new())),
            ],
        ] {
            assert!(original
                .changes(LifecycleSnapshot {
                    entries,
                    bindings: HashMap::new()
                })
                .is_err());
        }
        // Construct a wire reply with an absent entry carrying data.
        let present = encode_wire(&[]).unwrap();
        let absent = encode_wire(&[ApprovedFile {
            relative: "a.txt",
            bytes: b"not absent",
        }])
        .unwrap();
        let mut malformed = b"LOL1".to_vec();
        malformed.extend_from_slice(&(present.len() as u32).to_le_bytes());
        malformed.extend_from_slice(&present);
        malformed.extend_from_slice(&absent);
        assert!(LifecycleSnapshot::decode(&malformed).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_authorization_precedes_source_reads_and_supports_absent_names() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let cancelled = AtomicBool::new(false);
        let names = vec!["a.txt".to_owned(), "future.txt".to_owned()];
        std::fs::write(root.path().join("a.txt"), b"original").unwrap();
        let denied = prepare_authorized_lifecycle(root.path(), &names, &cancelled, |_, _| false)
            .expect_err("denied");
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        let unsafe_names = vec!["../secret.txt".to_owned()];
        assert!(prepare_authorized_lifecycle(
            root.path(),
            &unsafe_names,
            &cancelled,
            |_, _| panic!("unsafe name must not reach approval")
        )
        .is_err());
        let (project, pinned, snapshot) =
            prepare_authorized_lifecycle(root.path(), &names, &cancelled, |path, selected| {
                assert_eq!(path, root.path().canonicalize().unwrap());
                assert_eq!(selected, names.as_slice());
                true
            })
            .unwrap();
        assert_eq!(
            snapshot.entries,
            vec![
                ("a.txt".into(), Some(b"original".to_vec())),
                ("future.txt".into(), None),
            ]
        );
        verify_native_handle(&pinned, &project, true).unwrap();
        drop(pinned);
        let error = prepare_authorized_lifecycle(root.path(), &names, &cancelled, |_, _| {
            cancelled.store(true, Ordering::Release);
            true
        })
        .expect_err("cancelled");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!root.path().join("future.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn native_lifecycle_snapshot_requires_verified_existing_parents() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::create_dir(root.join("src/directory.txt")).unwrap();
        std::fs::write(root.join("src/empty.txt"), b"").unwrap();
        let snapshot =
            read_lifecycle_root(&root, &["src/missing.txt", "src/empty.txt"], true).unwrap();
        assert_eq!(
            snapshot.entries,
            vec![
                ("src/missing.txt".into(), None),
                ("src/empty.txt".into(), Some(Vec::new())),
            ]
        );
        assert!(read_lifecycle_root(&root, &["src/missing.txt"], false).is_err());
        assert!(read_lifecycle_root(&root, &["absent-parent/a.txt"], true).is_err());
        assert!(read_lifecycle_root(&root, &["src/directory.txt"], true).is_err());
        std::fs::hard_link(root.join("src/empty.txt"), root.join("src/alias.txt")).unwrap();
        assert!(read_lifecycle_root(&root, &["src/alias.txt"], true).is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows symlink creation privileges"]
    fn native_lifecycle_snapshot_does_not_treat_dangling_links_as_absent() {
        use std::os::windows::fs::symlink_file;
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().canonicalize().unwrap();
        symlink_file(root.join("missing.txt"), root.join("link.txt")).unwrap();
        assert!(read_lifecycle_root(&root, &["link.txt"], true).is_err());
    }

    #[test]
    fn lifecycle_staging_preserves_absence_without_placeholder_files() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = LifecycleSnapshot {
            bindings: HashMap::new(),
            entries: vec![
                ("src/empty.txt".into(), Some(Vec::new())),
                ("new/future.txt".into(), None),
            ],
        };
        stage_lifecycle(root.path(), &snapshot).unwrap();
        assert!(root.path().join("src/empty.txt").is_file());
        assert!(root.path().join("new").is_dir());
        assert!(!root.path().join("new/future.txt").exists());
        assert!(stage_lifecycle(root.path(), &snapshot).is_err());
    }

    #[test]
    fn returned_proposals_are_bound_to_exact_original_names_and_bytes() {
        let original = [
            ApprovedFile {
                relative: "src/a.txt",
                bytes: b"original",
            },
            ApprovedFile {
                relative: "src/b.bin",
                bytes: b"\0\xff",
            },
        ];
        let replacement = [ApprovedFile {
            relative: "src/a.txt",
            bytes: b"changed",
        }];
        let proposals =
            proposals_from_wire(&original, &encode_wire(&replacement).unwrap()).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].relative, "src/a.txt");
        assert_eq!(proposals[0].original_sha256, digest(b"original"));
        assert_eq!(proposals[0].replacement, b"changed");
        assert!(proposals_from_wire(&original, &encode_wire(&[]).unwrap())
            .unwrap()
            .is_empty());
        for file in [
            ApprovedFile {
                relative: "src/new.txt",
                bytes: b"new",
            },
            ApprovedFile {
                relative: "src/A.txt",
                bytes: b"changed",
            },
            ApprovedFile {
                relative: "src/a.txt",
                bytes: b"original",
            },
        ] {
            assert!(proposals_from_wire(&original, &encode_wire(&[file]).unwrap()).is_err());
        }
    }

    #[test]
    fn wire_manifest_roundtrips_binary_and_empty_files() {
        let input = [
            ApprovedFile {
                relative: "src/data.bin",
                bytes: b"\0\xff\r\n",
            },
            ApprovedFile {
                relative: "src/empty.txt",
                bytes: b"",
            },
        ];
        let wire = encode_wire(&input).unwrap();
        let decoded = decode_wire(&wire).unwrap();
        let files = decoded.files();
        assert_eq!(files.len(), input.len());
        for (actual, expected) in files.iter().zip(input.iter()) {
            assert_eq!(actual.relative, expected.relative);
            assert_eq!(actual.bytes, expected.bytes);
        }
        assert!(decode_wire(&encode_wire(&[]).unwrap())
            .unwrap()
            .files()
            .is_empty());
    }

    #[test]
    fn wire_manifest_rejects_truncation_tampering_and_trailing_data() {
        let valid = encode_wire(&[ApprovedFile {
            relative: "a.txt",
            bytes: b"original",
        }])
        .unwrap();
        for len in 0..valid.len() {
            assert!(decode_wire(&valid[..len]).is_err(), "accepted prefix {len}");
        }
        let mut corrupted = valid.clone();
        *corrupted.last_mut().unwrap() ^= 1;
        assert!(decode_wire(&corrupted).is_err());
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(decode_wire(&trailing).is_err());
        let mut oversized = valid.clone();
        oversized[4..8].copy_from_slice(&((MAX_FILE_BYTES + 1) as u32).to_le_bytes());
        assert!(decode_wire(&oversized).is_err());
        let mut count = valid.clone();
        count[..2].copy_from_slice(&((MAX_FILES + 1) as u16).to_le_bytes());
        assert!(decode_wire(&count).is_err());
    }

    #[test]
    fn wire_manifest_revalidates_paths_and_collisions_after_decoding() {
        // Assemble malformed manifests independently of the encoder,
        // which already rejects them.
        fn unchecked(paths: &[&str]) -> Vec<u8> {
            let mut wire = (paths.len() as u16).to_le_bytes().to_vec();
            for path in paths {
                wire.extend_from_slice(&(path.len() as u16).to_le_bytes());
                wire.extend_from_slice(&1u32.to_le_bytes());
                wire.extend_from_slice(&digest(b"x"));
                wire.extend_from_slice(path.as_bytes());
                wire.push(b'x');
            }
            wire
        }
        for paths in [
            &["../x"][..],
            &["C:/x"][..],
            &[".env"][..],
            &["src/A.rs", "SRC/a.rs"][..],
            &["src", "src/a.rs"][..],
        ] {
            assert!(decode_wire(&unchecked(paths)).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_or_ambiguous_windows_paths() {
        for path in [
            "",
            "/src/a",
            "../a",
            "src/../a",
            "C:/a",
            "a:b",
            "src\\a",
            "src//a",
            "a.",
            "a ",
            "NUL.txt",
            "COM1.rs",
            "LPT9",
            ".git/config",
            ".env.production",
            "secrets/token",
            "id_rsa",
            "cert.PEM",
            "NUL .txt",
            "src/中.rs",
            ".ssh/config",
            "a~1.txt",
        ] {
            assert!(validate_path(path).is_err(), "{path}");
        }
        assert_eq!(validate_path("src/Main.rs").unwrap(), "src/main.rs");
        assert_eq!(
            validate_path("src/Éléments utiles.rs").unwrap(),
            "src/éléments utiles.rs"
        );
        assert!(validate_path(".gitignore").is_ok());
        assert!(validate_path("src/.editorconfig").is_ok());
        let accented = ["src/É.rs", "src/é.rs"].map(|relative| ApprovedFile {
            relative,
            bytes: b"x",
        });
        assert!(validate(&accented).is_err());
        for paths in [
            ["src/A.rs", "SRC/a.rs"],
            ["src/A.rs", "SRC/b.rs"],
            ["src", "src/a.rs"],
        ] {
            let files = paths.map(|relative| ApprovedFile {
                relative,
                bytes: b"x",
            });
            assert!(validate(&files).is_err());
        }
    }

    #[test]
    fn validates_limits_before_creating_files() {
        let dir = tempfile::tempdir().unwrap();
        let oversized = vec![0; MAX_FILE_BYTES + 1];
        let files = [
            ApprovedFile {
                relative: "valid.rs",
                bytes: b"safe",
            },
            ApprovedFile {
                relative: "large.bin",
                bytes: &oversized,
            },
        ];
        assert!(stage(dir.path(), &files).is_err());
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        let maximum = vec![0; MAX_FILE_BYTES];
        let names = ["a", "b", "c", "d", "e"];
        let files = names.map(|relative| ApprovedFile {
            relative,
            bytes: &maximum,
        });
        assert!(validate(&files).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn snapshot_authorization_precedes_source_reads_and_respects_cancellation() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let cancelled = AtomicBool::new(false);
        let missing = vec!["missing.txt".to_owned()];
        let error = prepare_authorized_snapshot(root.path(), &missing, &cancelled, |_, _| false)
            .err()
            .expect("denied");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let invalid = vec!["../secret.txt".to_owned()];
        assert!(
            prepare_authorized_snapshot(root.path(), &invalid, &cancelled, |_, _| {
                panic!("unsafe path must not reach approval")
            })
            .is_err()
        );
        let names = vec!["a.txt".to_owned()];
        std::fs::write(root.path().join("a.txt"), b"approved data").unwrap();
        let snapshot =
            prepare_authorized_snapshot(root.path(), &names, &cancelled, |project, files| {
                assert_eq!(project, root.path().canonicalize().unwrap());
                assert_eq!(files, names.as_slice());
                true
            })
            .unwrap();
        assert_eq!(snapshot.files()[0].bytes, b"approved data");
        let error = prepare_authorized_snapshot(root.path(), &names, &cancelled, |_, _| {
            cancelled.store(true, Ordering::Release);
            true
        })
        .err()
        .expect("cancelled");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(
            prepare_authorized_snapshot(root.path(), &names, &cancelled, |_, _| {
                panic!("pre-cancelled operation must not request approval")
            })
            .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_readonly_tools_never_follow_links_or_secret_paths() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir_all(root.join("output")).unwrap();
        std::fs::write(root.join("output/published.log"), b"published").unwrap();
        std::fs::write(root.join(".env"), b"secret").unwrap();
        let outside = outer.path().join("external.txt");
        std::fs::write(&outside, b"external").unwrap();
        std::fs::hard_link(&outside, root.join("alias.txt")).unwrap();
        assert_eq!(
            readonly_text(&root, Path::new("output/published.log"), 1024).unwrap(),
            "published"
        );
        assert!(readonly_text(&root, Path::new("output/published.log"), 2).is_err());
        for path in [".env", "alias.txt", "../external.txt", "output/../.env"] {
            assert!(
                readonly_text(&root, Path::new(path), 1024).is_err(),
                "{path}"
            );
        }
        let (names, _) = readonly_list(&root, Path::new("."), true, 250).unwrap();
        assert_eq!(names, vec!["output/published.log".to_owned()]);
        assert!(readonly_list(&root, Path::new(".."), true, 250).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn approved_source_rejects_hard_links_and_missing_files() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), b"approved").unwrap();
        let snapshot = read_approved(&root, &["src/main.rs"]).unwrap();
        let files = snapshot.files();
        assert_eq!(files[0].bytes, b"approved");
        assert!(read_approved(&root, &["src/missing.rs"]).is_err());
        let outside = outer.path().join("outside.txt");
        std::fs::write(&outside, b"external").unwrap();
        std::fs::hard_link(&outside, root.join("alias.txt")).unwrap();
        assert!(read_approved(&root, &["alias.txt"]).is_err());
        assert!(read_approved(&root, &["src/../alias.txt"]).is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires permission to create Windows symbolic links"]
    fn approved_source_rejects_reparse_points() {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        let outside = outer.path().join("external");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("input.txt"), b"external").unwrap();
        symlink_file(outside.join("input.txt"), root.join("alias.txt")).unwrap();
        symlink_dir(&outside, root.join("linked")).unwrap();
        assert!(read_approved(&root, &["alias.txt"]).is_err());
        assert!(read_approved(&root, &["linked/input.txt"]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn verified_writer_truncates_and_refuses_wrong_path_or_oversized_input() {
        use std::os::windows::fs::OpenOptionsExt;
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().canonicalize().unwrap();
        let target = root.join("a.txt");
        std::fs::write(&target, b"original-long").unwrap();
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&target)
            .unwrap();
        assert!(source::write_verified(&mut file, &root.join("other.txt"), b"bad", 10).is_err());
        assert!(source::write_verified(&mut file, &target, b"too long", 3).is_err());
        assert_eq!(file.metadata().unwrap().len(), 13);
        source::write_verified(&mut file, &target, b"new", 10).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 3);
        source::write_verified(&mut file, &target, b"", 10).unwrap();
        drop(file);
        assert_eq!(std::fs::read(&target).unwrap(), b"");
    }

    #[cfg(windows)]
    #[test]
    fn replacement_rechecks_live_content_and_preserves_unapproved_files() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("a.txt");
        let other = root.join("b.txt");
        std::fs::write(&path, b"original-long").unwrap();
        std::fs::write(&other, b"unapproved").unwrap();
        let before = read_approved(&root, &["a.txt"]).unwrap();
        let after = ApprovedSnapshot {
            files: vec![("a.txt".into(), b"new".to_vec())],
        };
        let mut changes = propose(&before, after).unwrap();
        let proposal = changes.pop().unwrap();
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&recovery).unwrap();

        std::fs::write(&path, b"user edit").unwrap();
        assert!(apply_approved_replacement(&root, &recovery, &before, &proposal).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"user edit");
        std::fs::write(&path, b"original-long").unwrap();
        let journal_path = apply_approved_replacement(&root, &recovery, &before, &proposal)
            .unwrap()
            .unwrap();
        let record = journal::decode(&std::fs::read(journal_path).unwrap()).unwrap();
        assert_eq!(record.original_bytes().unwrap(), b"original-long");
        assert_eq!(
            record.classify(b"new").unwrap(),
            RecoveryState::ReplacementPresent
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&other).unwrap(), b"unapproved");
        assert!(apply_approved_replacement(&root, &recovery, &before, &proposal).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn replacement_refuses_existing_handles_and_hard_links() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("a.txt");
        std::fs::write(&path, b"old").unwrap();
        let before = read_approved(&root, &["a.txt"]).unwrap();
        let after = ApprovedSnapshot {
            files: vec![("a.txt".into(), b"new".to_vec())],
        };
        let changes = propose(&before, after).unwrap();
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&recovery).unwrap();
        let held = std::fs::File::open(&path).unwrap();
        assert!(apply_approved_replacement(&root, &recovery, &before, &changes[0]).is_err());
        drop(held);
        let alias = outer.path().join("alias.txt");
        std::fs::hard_link(&path, &alias).unwrap();
        assert!(apply_approved_replacement(&root, &recovery, &before, &changes[0]).is_err());
        assert_eq!(std::fs::read(&alias).unwrap(), b"old");
    }

    #[test]
    fn recovery_names_are_exact_and_cannot_escape_directory() {
        assert!(recovery_filename(
            "loors-recovery-0123456789abcdef0123456789abcdef.bin"
        ));
        for name in [
            "loors-recovery-abc.bin",
            "../loors-recovery-0123456789abcdef0123456789abcdef.bin",
            "loors-recovery-0123456789abcdef0123456789abcdef.bin:stream",
            "loors-recovery-0123456789abcdef0123456789abcdeF.bin",
            "loors-recovery-0123456789abcdef0123456789abcdef.bin.bak",
        ] {
            assert!(!recovery_filename(name), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn inventory_is_read_only_and_distinguishes_invalid_records() {
        let outer = tempfile::tempdir().unwrap();
        let recovery = outer.path().join("recovery");
        assert!(!scan_recovery(&recovery).incomplete);
        assert!(!recovery.exists());
        std::fs::create_dir(&recovery).unwrap();
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        // Project need not exist: startup never opens it.
        let record =
            RecoveryRecord::new(&outer.path().join("missing-project"), &proposal, b"old").unwrap();
        let valid = journal::persist(&recovery, &record).unwrap();
        let invalid = recovery.join("loors-recovery-00000000000000000000000000000000.bin");
        std::fs::write(&invalid, b"not encrypted").unwrap();
        std::fs::write(recovery.join("other.txt"), b"ignored").unwrap();
        let result = scan_recovery(&recovery);
        assert_eq!(result.valid, 1);
        assert_eq!(result.unreadable, 1);
        assert!(!result.incomplete);
        assert!(valid.exists() && invalid.exists());
        let listing = list_recovery(&recovery);
        assert_eq!(listing.entries.len(), 2);
        assert!(listing.entries.iter().any(
            |entry| entry.relative.as_deref() == Some("a.txt") && entry.status == "unverified"
        ));
        assert!(listing
            .entries
            .iter()
            .any(|entry| entry.relative.is_none() && entry.status == "unreadable"));
        let json = serde_json::to_string(&listing).unwrap();
        assert!(!json.contains("original_base64"));
        assert!(!json.contains("missing-project"));
    }

    #[cfg(windows)]
    #[test]
    fn inspect_recovery_checks_only_selected_project_and_never_writes() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let other = outer.path().join("other");
        let recovery = outer.path().join("recovery");
        for path in [&project, &other, &recovery] {
            std::fs::create_dir(path).unwrap();
        }
        let target = project.join("a.txt");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(other.join("a.txt"), b"new").unwrap();
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let record =
            RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
        let path = journal::persist(&recovery, &record).unwrap();
        let id = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(inspect(&recovery, id, &other).unwrap(), "project_mismatch");
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "original_intact");
        std::fs::write(&target, b"new").unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        assert_eq!(
            restore(&recovery, id, &project, |_| panic!(
                "legacy identity missing"
            ))
            .unwrap(),
            "needs_review"
        );
        std::fs::write(&target, b"user edit").unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
        std::fs::remove_file(&target).unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "unavailable");
        assert!(inspect(&recovery, "../outside.bin", &project).is_err());
        assert!(path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn restore_requires_confirmation_and_preserves_later_edits() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let target = project.join("a.txt");
        std::fs::write(&target, b"old").unwrap();
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let snapshot = read_approved(&project, &["a.txt"]).unwrap();
        let path = apply_approved_replacement(&project, &recovery, &snapshot, &proposal)
            .unwrap()
            .unwrap();
        let id = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            restore(&recovery, id, &project, |_| false).unwrap(),
            "cancelled"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        // Simulate an edit during the confirmation dialog.
        assert!(restore(&recovery, id, &project, |_| {
            std::fs::write(&target, b"user edit").unwrap();
            true
        })
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
        assert_eq!(
            restore(&recovery, id, &project, |_| panic!(
                "must not confirm conflict"
            ))
            .unwrap(),
            "needs_review"
        );
        std::fs::write(&target, b"new").unwrap();
        assert_eq!(
            restore(&recovery, id, &project, |_| true).unwrap(),
            "restored"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(path.exists());
        assert_eq!(scan_recovery(&recovery).valid, 2);
        assert_eq!(
            restore(&recovery, id, &project, |_| panic!("already restored")).unwrap(),
            "original_intact"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_writer_rejects_same_content_file_substitution_and_parent_replacement() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("a.txt"), b"same").unwrap();
        std::fs::write(root.join("b.txt"), b"same").unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let snapshot =
            read_lifecycle_root(&root, &["a.txt", "b.txt", "src/new.txt"], true).unwrap();
        let mut blocked = false;
        for name in ["a.txt", "b.txt"] {
            if substitution_blocked(std::fs::rename(
                root.join(name),
                root.join(format!("{name}.previous")),
            )) {
                blocked = true;
                continue;
            }
            std::fs::write(root.join(name), b"same").unwrap();
        }
        if !substitution_blocked(std::fs::rename(root.join("src"), root.join("src.previous"))) {
            std::fs::create_dir(root.join("src")).unwrap();
        } else {
            blocked = true;
        }
        if blocked {
            // The pinned snapshot made substitution impossible.
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"same");
            assert!(list_recovery(&recovery).entries.is_empty());
            return;
        }
        for change in [
            LifecycleChange::Replace {
                relative: "a.txt".into(),
                original_sha256: digest(b"same"),
                bytes: b"new".to_vec(),
            },
            LifecycleChange::Delete {
                relative: "b.txt".into(),
                original_sha256: digest(b"same"),
            },
            LifecycleChange::Create {
                relative: "src/new.txt".into(),
                bytes: b"new".to_vec(),
            },
        ] {
            assert!(apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).is_err());
        }
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"same");
        assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"same");
        assert!(!root.join("src/new.txt").exists());
        assert!(list_recovery(&recovery).entries.is_empty());
        // The broker cannot transmit native host bindings.
        let decoded = LifecycleSnapshot::decode(&snapshot.encode().unwrap()).unwrap();
        assert!(decoded.bindings.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn batch_execution_stops_after_first_failed_inverse() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let names = ["a.txt", "b.txt", "c.txt"];
        for name in names {
            std::fs::write(root.join(name), b"old").unwrap();
        }
        let pinned = open_native_directory(&root).unwrap();
        let snapshot = read_lifecycle_root(&root, &names, true).unwrap();
        let mut group = RecoveryGroup {
            id: "0123456789abcdef0123456789abcdef".into(),
            ordinal: 1,
            proposed: 3,
        };
        let mut originals = Vec::new();
        for (index, name) in names.iter().enumerate() {
            group.ordinal = index + 1;
            originals.push(
                apply_grouped_lifecycle(
                    &root,
                    &pinned,
                    &recovery,
                    &snapshot,
                    &LifecycleChange::Replace {
                        relative: (*name).into(),
                        original_sha256: digest(b"old"),
                        bytes: b"new".to_vec(),
                    },
                    Some(&group),
                )
                .unwrap(),
            );
        }
        // Read sharing permits preflight but prevents the writer from
        // acquiring its required non-sharing handle on the second step.
        let held = std::fs::File::open(root.join("b.txt")).unwrap();
        assert_eq!(
            preflight_batch(&recovery, &group.id, &root).unwrap().status,
            "ready_for_recheck"
        );
        let result = execute_batch(&recovery, &group.id, &root, |_| true).unwrap();
        drop(held);
        assert_eq!(result.status, "partial");
        assert_eq!(
            result
                .steps
                .iter()
                .map(|step| step.status)
                .collect::<Vec<_>>(),
            vec!["restored", "unverified_failure", "not_attempted"]
        );
        assert_eq!(std::fs::read(root.join("c.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
        assert!(originals.iter().all(|path| path.exists()));
        assert_eq!(list_recovery(&recovery).entries.len(), 4);
        let plan = preflight_batch(&recovery, &group.id, &root).unwrap();
        assert_eq!(plan.status, "ready_for_recheck");
        assert_eq!(plan.steps[0].status, "already_restored");
        let resumed = execute_batch(&recovery, &group.id, &root, |_| true).unwrap();
        assert_eq!(resumed.status, "restored");
        assert_eq!(resumed.steps[0].status, "already_restored");
        assert!(names
            .iter()
            .all(|name| std::fs::read(root.join(name)).unwrap() == b"old"));
        assert_eq!(list_recovery(&recovery).entries.len(), 6);
        assert_eq!(
            preflight_batch(&recovery, &group.id, &root).unwrap().status,
            "already_restored"
        );
        // A later edit invalidates the previously completed step.
        std::fs::write(root.join("c.txt"), b"user").unwrap();
        assert_eq!(
            preflight_batch(&recovery, &group.id, &root).unwrap().status,
            "needs_review"
        );
    }

    #[cfg(windows)]
    #[test]
    fn batch_execution_rechecks_approval_and_retains_source_records() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, b"old").unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let snapshot = read_lifecycle_root(&root, &["a.txt", "b.txt"], true).unwrap();
        let mut group = RecoveryGroup {
            id: "0123456789abcdef0123456789abcdef".into(),
            ordinal: 1,
            proposed: 2,
        };
        let first = apply_grouped_lifecycle(
            &root,
            &pinned,
            &recovery,
            &snapshot,
            &LifecycleChange::Replace {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                bytes: b"new".to_vec(),
            },
            Some(&group),
        )
        .unwrap();
        group.ordinal = 2;
        let second = apply_grouped_lifecycle(
            &root,
            &pinned,
            &recovery,
            &snapshot,
            &LifecycleChange::Create {
                relative: "b.txt".into(),
                bytes: b"created".to_vec(),
            },
            Some(&group),
        )
        .unwrap();
        let reviewed = preflight_batch(&recovery, &group.id, &root)
            .unwrap()
            .fingerprint()
            .unwrap();
        assert_eq!(
            execute_reviewed_batch(&recovery, &group.id, &root, &"0".repeat(64), |_| panic!(
                "Stale plan must not request approval"
            ))
            .unwrap()
            .status,
            "plan_changed"
        );
        assert_eq!(
            execute_reviewed_batch(&recovery, &group.id, &root, &reviewed, |_| false)
                .unwrap()
                .status,
            "cancelled"
        );
        assert_eq!(
            execute_batch(&recovery, &group.id, &root, |_| false)
                .unwrap()
                .status,
            "cancelled"
        );
        assert_eq!(
            execute_batch(&recovery, &group.id, &root, |_| {
                std::fs::write(&a, b"user edit").unwrap();
                true
            })
            .unwrap()
            .status,
            "plan_changed"
        );
        assert_eq!(std::fs::read(&b).unwrap(), b"created");
        std::fs::write(&a, b"new").unwrap();
        let result = execute_batch(&recovery, &group.id, &root, |plan| {
            assert_eq!(plan.steps[0].inverse, "delete");
            assert_eq!(plan.steps[1].inverse, "replace");
            true
        })
        .unwrap();
        assert_eq!(result.status, "restored");
        assert!(result.steps.iter().all(|step| step.status == "restored"));
        assert_eq!(std::fs::read(&a).unwrap(), b"old");
        assert!(!b.exists());
        assert!(first.exists() && second.exists());
        assert_eq!(list_recovery(&recovery).entries.len(), 4);
        assert_eq!(
            preflight_batch(&recovery, &group.id, &root).unwrap().status,
            "already_restored"
        );
    }

    #[cfg(windows)]
    #[test]
    fn batch_preflight_is_read_only_and_refuses_conflicts_or_missing_records() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        let pinned = open_native_directory(&root).unwrap();
        let snapshot = read_lifecycle_root(&root, &["a.txt", "b.txt"], true).unwrap();
        let mut group = RecoveryGroup {
            id: "0123456789abcdef0123456789abcdef".into(),
            ordinal: 1,
            proposed: 2,
        };
        let first = apply_grouped_lifecycle(
            &root,
            &pinned,
            &recovery,
            &snapshot,
            &LifecycleChange::Create {
                relative: "a.txt".into(),
                bytes: b"a".to_vec(),
            },
            Some(&group),
        )
        .unwrap();
        let partial = preflight_batch(&recovery, &group.id, &root).unwrap();
        assert_eq!(partial.status, "incomplete_group");
        group.ordinal = 2;
        let second = apply_grouped_lifecycle(
            &root,
            &pinned,
            &recovery,
            &snapshot,
            &LifecycleChange::Create {
                relative: "b.txt".into(),
                bytes: b"b".to_vec(),
            },
            Some(&group),
        )
        .unwrap();
        let plan = preflight_batch(&recovery, &group.id, &root).unwrap();
        assert_eq!(plan.status, "ready_for_recheck");
        assert_eq!(
            plan.steps
                .iter()
                .map(|step| step.ordinal)
                .collect::<Vec<_>>(),
            vec![2, 1]
        );
        assert_eq!(plan.steps[0].inverse, "delete");
        std::fs::write(&b, b"user edit").unwrap();
        let conflict = preflight_batch(&recovery, &group.id, &root).unwrap();
        assert_eq!(conflict.status, "needs_review");
        assert_eq!(std::fs::read(&a).unwrap(), b"a");
        assert_eq!(std::fs::read(&b).unwrap(), b"user edit");
        assert!(first.exists() && second.exists());
        let corrupt = recovery.join("loors-recovery-ffffffffffffffffffffffffffffffff.bin");
        std::fs::write(&corrupt, b"corrupt").unwrap();
        assert_eq!(
            preflight_batch(&recovery, &group.id, &root).unwrap().status,
            "incomplete_inventory"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_group_is_persisted_before_each_mutation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        std::fs::write(root.join("replace.txt"), b"old").unwrap();
        std::fs::write(root.join("delete.txt"), b"old").unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let snapshot =
            read_lifecycle_root(&root, &["replace.txt", "delete.txt", "create.txt"], true).unwrap();
        let changes = [
            LifecycleChange::Replace {
                relative: "replace.txt".into(),
                original_sha256: digest(b"old"),
                bytes: b"new".to_vec(),
            },
            LifecycleChange::Delete {
                relative: "delete.txt".into(),
                original_sha256: digest(b"old"),
            },
            LifecycleChange::Create {
                relative: "create.txt".into(),
                bytes: b"new".to_vec(),
            },
        ];
        let mut group = RecoveryGroup {
            id: "0123456789abcdef0123456789abcdef".into(),
            ordinal: 1,
            proposed: 3,
        };
        for (index, change) in changes.iter().enumerate() {
            group.ordinal = index + 1;
            let path =
                apply_grouped_lifecycle(&root, &pinned, &recovery, &snapshot, change, Some(&group))
                    .unwrap();
            let record = journal::decode(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(record.group.as_ref(), Some(&group));
        }
        let listing = list_recovery(&recovery);
        assert_eq!(listing.entries.len(), 3);
        assert!(listing
            .entries
            .iter()
            .all(|entry| entry.group.as_ref().is_some_and(|g| g.id == group.id)));
        let mut record =
            RecoveryRecord::new_lifecycle(&root, "other.txt", None, Some(b"x")).unwrap();
        group.ordinal = 4;
        record.group = Some(group);
        assert!(record.original_state().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn unified_recovery_dispatch_uses_authenticated_operation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        std::fs::write(root.join("replace.txt"), b"old").unwrap();
        std::fs::write(root.join("delete.txt"), b"removed").unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let snapshot =
            read_lifecycle_root(&root, &["replace.txt", "delete.txt", "create.txt"], true).unwrap();
        let changes = [
            (
                LifecycleChange::Replace {
                    relative: "replace.txt".into(),
                    original_sha256: digest(b"old"),
                    bytes: b"new".to_vec(),
                },
                "replace",
                Some(&b"new"[..]),
                Some(&b"old"[..]),
            ),
            (
                LifecycleChange::Delete {
                    relative: "delete.txt".into(),
                    original_sha256: digest(b"removed"),
                },
                "create",
                None,
                Some(&b"removed"[..]),
            ),
            (
                LifecycleChange::Create {
                    relative: "create.txt".into(),
                    bytes: b"added".to_vec(),
                },
                "delete",
                Some(&b"added"[..]),
                None,
            ),
        ];
        for (change, expected, before, after) in changes {
            let journal = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            let id = journal.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                restore_any(
                    &recovery,
                    id,
                    &root,
                    |_, operation, actual_before, actual_after| {
                        assert_eq!(operation, expected);
                        assert_eq!(actual_before, before);
                        assert_eq!(actual_after, after);
                        false
                    }
                )
                .unwrap(),
                "cancelled"
            );
            assert_eq!(
                restore_any(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
        }
        assert_eq!(std::fs::read(root.join("replace.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(root.join("delete.txt")).unwrap(), b"removed");
        assert!(!root.join("create.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn replacement_recovery_rejects_recreated_file_and_project_directory() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        let moved_project = outer.path().join("moved-project");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let target = project.join("a.txt");
        let moved = project.join("moved.txt");
        std::fs::write(&target, b"old").unwrap();
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let snapshot = read_approved(&project, &["a.txt"]).unwrap();
        let path = apply_approved_replacement(&project, &recovery, &snapshot, &proposal)
            .unwrap()
            .unwrap();
        let record = journal::decode(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(record.version, 7);
        assert_eq!(record.replacement_directories.as_ref().unwrap().len(), 1);
        let id = path.file_name().unwrap().to_str().unwrap();
        let blocked = std::cell::Cell::new(false);
        let restored = restore(&recovery, id, &project, |_| {
            if substitution_blocked(std::fs::rename(&target, &moved)) {
                blocked.set(true);
                return false;
            }
            std::fs::write(&target, b"new").unwrap();
            true
        });
        if blocked.get() {
            // Substitute after the confirmation released its handles.
            assert_eq!(restored.unwrap(), "cancelled");
            std::fs::rename(&target, &moved).unwrap();
            std::fs::write(&target, b"new").unwrap();
        } else {
            assert!(restored.is_err());
        }
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        std::fs::remove_file(&target).unwrap();
        std::fs::rename(&moved, &target).unwrap();
        assert_eq!(
            inspect(&recovery, id, &project).unwrap(),
            "replacement_present"
        );
        std::fs::rename(&project, &moved_project).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::rename(moved_project.join("a.txt"), &target).unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        assert_eq!(
            restore(&recovery, id, &project, |_| panic!("wrong project")).unwrap(),
            "needs_review"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_restore_deleted_file_never_overwrites_a_new_file() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        std::fs::write(&target, b"old").unwrap();
        let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Delete {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            restore(&recovery, id, &root, |_| panic!("legacy restore")).unwrap(),
            "unavailable"
        );
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |path, op, before, after| {
                assert_eq!(path, target.as_path());
                assert_eq!(op, "create");
                assert_eq!(before, None);
                assert_eq!(after, Some(&b"old"[..]));
                false
            })
            .unwrap(),
            "cancelled"
        );
        assert!(!target.exists());
        assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
            std::fs::write(&target, b"user file").unwrap();
            true
        })
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"user file");
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("conflict")).unwrap(),
            "needs_review"
        );
        std::fs::remove_file(&target).unwrap();
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
            "restored"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(journal_path.exists());
        assert_eq!(scan_recovery(&recovery).valid, 2);
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!(
                "already restored"
            ))
            .unwrap(),
            "original_intact"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_recovery_rejects_recreated_parent_even_with_original_file() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let parent = root.join("src");
        let moved = root.join("moved");
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(parent.join("deleted.txt"), b"old").unwrap();
        let snapshot =
            read_lifecycle_root(&root, &["src/deleted.txt", "src/created.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let delete = LifecycleChange::Delete {
            relative: "src/deleted.txt".into(),
            original_sha256: digest(b"old"),
        };
        let create = LifecycleChange::Create {
            relative: "src/created.txt".into(),
            bytes: b"new".to_vec(),
        };
        let deletion = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &delete).unwrap();
        let creation = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &create).unwrap();
        drop(pinned);
        let deletion_id = deletion.file_name().unwrap().to_str().unwrap();
        let creation_id = creation.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            inspect(&recovery, deletion_id, &root).unwrap(),
            "replacement_present"
        );
        assert_eq!(
            inspect(&recovery, creation_id, &root).unwrap(),
            "replacement_present"
        );
        std::fs::rename(&parent, &moved).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::fs::rename(moved.join("created.txt"), parent.join("created.txt")).unwrap();
        for id in [deletion_id, creation_id] {
            assert_eq!(inspect(&recovery, id, &root).unwrap(), "needs_review");
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong parent"))
                    .unwrap(),
                "needs_review"
            );
        }
        assert!(!parent.join("deleted.txt").exists());
        assert_eq!(std::fs::read(parent.join("created.txt")).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_deletion_restores_native_timestamps() {
        use std::os::windows::fs::MetadataExt;
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        std::fs::write(&target, b"old").unwrap();
        // Whole-day values also avoid subsecond filesystem rounding.
        let times = RecoveryTimes {
            created: 132537600000000000,
            accessed: 132538464000000000,
            modified: 132539328000000000,
        };
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target)
            .unwrap();
        source::restore_times(&file, times).unwrap();
        drop(file);
        let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Delete {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(record.version, 9);
        let saved_security =
            decode_recovery_security(record.original_security.as_deref().unwrap()).unwrap();
        let saved = record.original_times.unwrap();
        assert_eq!(saved.created, times.created);
        assert_eq!(saved.modified, times.modified);
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
            "restored"
        );
        let metadata = std::fs::metadata(&target).unwrap();
        assert_eq!(metadata.creation_time(), saved.created);
        assert_eq!(metadata.last_write_time(), saved.modified);
        assert_eq!(metadata.last_access_time(), saved.accessed);
        let restored = std::fs::File::open(&target).unwrap();
        assert_eq!(
            source::recovery_security(&restored).unwrap(),
            saved_security
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }

    #[test]
    fn protected_dacl_records_reject_unprotected_or_unrelated_security() {
        assert!(validate_protected_dacl("D:P(A;;FA;;;OW)").is_ok());
        for invalid in [
            "D:(A;;FA;;;OW)",
            "D:PNO_ACCESS_CONTROL",
            "O:SYD:P(A;;FA;;;OW)",
            "D:P(A;;FA;;;OW)D:(A;;FA;;;WD)",
            "D:P(A;;FA;;;OW)S:(AU;SA;FA;;;WD)",
            "D:P\0(A;;FA;;;OW)",
        ] {
            assert!(validate_protected_dacl(invalid).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn protected_deletion_record_requires_matching_dacl_metadata() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().canonicalize().unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let times = RecoveryTimes {
            created: 132537600000000000,
            accessed: 132538464000000000,
            modified: 132539328000000000,
        };
        let mut record =
            RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
        record.version = 9;
        record.replacement_directories = Some(source::directory_identities(&pinned, &[]).unwrap());
        let mut descriptor = vec![0u8; 20];
        descriptor[0] = 1;
        descriptor[3] = 0x90; // Self-relative and protected.
        record.original_security = Some(STANDARD.encode(&descriptor));
        assert!(record.original_state().is_err());
        // A protected NULL DACL is never accepted for recreation.
        record.original_protected_dacl = Some("D:P(A;;FA;;;OW)".into());
        assert!(record.original_state().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn native_dacl_validation_rejects_non_dacl_sections_before_creation() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().canonicalize().unwrap();
        let target = root.join("private.txt");
        for sddl in [
            "D:P(A;;FA;;;OW)D:(A;;FA;;;WD)",
            "D:PNO_ACCESS_CONTROL",
            "D:P(A;;FA;;;OW)S:(AU;SA;FA;;;WD)",
        ] {
            assert!(source::create_with_protected_dacl(&target, sddl).is_err());
            assert!(!target.exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_recreates_protected_dacl_before_content() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("custom.txt");
        let mut file =
            source::create_with_protected_dacl(&target, "D:P(A;;FA;;;OW)(A;;FA;;;SY)").unwrap();
        use std::io::Write;
        file.write_all(b"private").unwrap();
        file.sync_all().unwrap();
        let expected = source::recovery_security(&file).unwrap();
        drop(file);
        let original = read_lifecycle_root(&root, &["custom.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Delete {
            relative: "custom.txt".into(),
            original_sha256: digest(b"private"),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
        let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(record.version, 9);
        assert!(record
            .original_protected_dacl
            .as_deref()
            .unwrap()
            .starts_with("D:P"));
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
            "restored"
        );
        let restored = std::fs::File::open(&target).unwrap();
        assert_eq!(source::recovery_security(&restored).unwrap(), expected);
        assert_eq!(std::fs::read(&target).unwrap(), b"private");
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_recovery_rejects_mismatched_security_before_writing() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        let times = RecoveryTimes {
            created: 132537600000000000,
            accessed: 132538464000000000,
            modified: 132539328000000000,
        };
        // Structurally bounded but intentionally different opaque bytes.
        // These bytes are never supplied to a native security API.
        let mut security = vec![0u8; 20];
        security[0] = 1;
        security[3] = 0x80;
        let mut record =
            RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
        record.version = 9;
        record.original_security = Some(STANDARD.encode(&security));
        let pinned = open_native_directory(&root).unwrap();
        record.replacement_directories = Some(source::directory_identities(&pinned, &[]).unwrap());
        let journal_path = journal::persist(&recovery, &record).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).is_err());
        assert!(!target.exists());
        assert!(journal_path.exists());
        assert_eq!(
            inspect(&recovery, id, &root).unwrap(),
            "replacement_present"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_undo_empty_creation_preserves_edits_and_records_inverse() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("empty.txt");
        let snapshot = read_lifecycle_root(&root, &["empty.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Create {
            relative: "empty.txt".into(),
            bytes: Vec::new(),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(record.version, 8);
        assert!(record.created_identity.is_some());
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |path, op, before, after| {
                assert_eq!(path, target.as_path());
                assert_eq!(op, "delete");
                assert_eq!(before, Some(&b""[..]));
                assert_eq!(after, None);
                false
            })
            .unwrap(),
            "cancelled"
        );
        assert!(target.is_file());
        assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
            std::fs::write(&target, b"user edit").unwrap();
            true
        })
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("conflict")).unwrap(),
            "needs_review"
        );
        std::fs::write(&target, b"").unwrap();
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
            "restored"
        );
        assert!(!target.exists());
        assert_eq!(scan_recovery(&recovery).valid, 2);
        assert!(journal_path.exists());
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!(
                "already restored"
            ))
            .unwrap(),
            "original_intact"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_undo_rejects_identical_content_from_a_different_file() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        let moved = root.join("moved.txt");
        let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Create {
            relative: "a.txt".into(),
            bytes: b"same".to_vec(),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        // Release the test's own pinned handles; only restore may hold any.
        drop((pinned, snapshot));
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            inspect(&recovery, id, &root).unwrap(),
            "replacement_present"
        );
        // Keep the original file alive so the filesystem cannot reuse its ID.
        let blocked = std::cell::Cell::new(false);
        let restored = restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
            if substitution_blocked(std::fs::rename(&target, &moved)) {
                blocked.set(true);
                return false;
            }
            std::fs::write(&target, b"same").unwrap();
            true
        });
        if blocked.get() {
            assert_eq!(restored.unwrap(), "cancelled");
            std::fs::rename(&target, &moved).unwrap();
            std::fs::write(&target, b"same").unwrap();
        } else {
            assert!(restored.is_err());
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"same");
        assert_eq!(inspect(&recovery, id, &root).unwrap(), "needs_review");
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong object")).unwrap(),
            "needs_review"
        );
        assert_eq!(std::fs::read(&moved).unwrap(), b"same");
        let pending = RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"same")).unwrap();
        let pending_path = journal::persist(&recovery, &pending).unwrap();
        let pending_id = pending_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            restore_lifecycle(&recovery, pending_id, &root, |_, _, _, _| panic!(
                "unverified creation"
            ))
            .unwrap(),
            "needs_review"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"same");
    }

    #[cfg(windows)]
    #[test]
    fn discard_preserves_conflicts_and_requires_confirmation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let target = project.join("a.txt");
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let record =
            RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
        let path = journal::persist(&recovery, &record).unwrap();
        let id = path.file_name().unwrap().to_str().unwrap();
        std::fs::write(&target, b"user edit").unwrap();
        assert_eq!(
            discard(&recovery, id, &project, |_| panic!("conflict")).unwrap(),
            "needs_review"
        );
        std::fs::write(&target, b"new").unwrap();
        assert_eq!(
            discard(&recovery, id, &project, |_| false).unwrap(),
            "cancelled"
        );
        assert!(path.exists());
        assert_eq!(
            discard(&recovery, id, &project, |_| {
                assert!(std::fs::write(&target, b"racing edit").is_err());
                true
            })
            .unwrap(),
            "discarded"
        );
        assert!(!path.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_discard_preserves_deleted_backup_until_restored() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        std::fs::write(&target, b"old").unwrap();
        let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Delete {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            discard(&recovery, id, &root, |_| panic!("only backup")).unwrap(),
            "unavailable"
        );
        assert!(journal_path.exists());
        assert_eq!(
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
            "restored"
        );
        assert_eq!(
            discard(&recovery, id, &root, |_| false).unwrap(),
            "cancelled"
        );
        assert!(journal_path.exists());
        assert_eq!(
            discard(&recovery, id, &root, |_| true).unwrap(),
            "discarded"
        );
        assert!(!journal_path.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }

    #[cfg(windows)]
    #[test]
    fn discard_cannot_remove_a_record_during_batch_reservation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let path = apply_lifecycle(
            &root,
            &pinned,
            &recovery,
            &snapshot,
            &LifecycleChange::Create {
                relative: "a.txt".into(),
                bytes: b"new".to_vec(),
            },
        )
        .unwrap();
        let id = path.file_name().unwrap().to_str().unwrap();
        let lock = journal::lock(&recovery).unwrap();
        assert!(discard(&recovery, id, &root, |_| panic!("active reservation")).is_err());
        assert!(path.exists());
        drop(lock);
        assert_eq!(
            discard(&recovery, id, &root, |_| true).unwrap(),
            "discarded"
        );
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_discard_never_deletes_project_files() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("a.txt");
        let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Create {
            relative: "a.txt".into(),
            bytes: b"new".to_vec(),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            discard(&recovery, id, &root, |_| false).unwrap(),
            "cancelled"
        );
        assert_eq!(
            discard(&recovery, id, &root, |_| true).unwrap(),
            "discarded"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        let snapshot = read_lifecycle_root(&root, &["b.txt"], true).unwrap();
        let change = LifecycleChange::Create {
            relative: "b.txt".into(),
            bytes: b"new".to_vec(),
        };
        let journal_path = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        let target = root.join("b.txt");
        std::fs::remove_file(&target).unwrap();
        assert_eq!(
            discard(&recovery, id, &root, |_| {
                std::fs::write(&target, b"user").unwrap();
                true
            })
            .unwrap(),
            "needs_review"
        );
        assert!(journal_path.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"user");
        std::fs::remove_file(&target).unwrap();
        assert_eq!(
            discard(&recovery, id, &root, |_| true).unwrap(),
            "discarded"
        );
        assert!(!target.exists());
    }

    #[cfg(windows)]
    #[test]
    fn batch_quota_reserves_every_required_slot_without_eviction() {
        let recovery = tempfile::tempdir().unwrap();
        let existing = journal::MAX_RETAINED_RECORDS - 1;
        for index in 0..existing {
            std::fs::write(
                recovery
                    .path()
                    .join(format!("loors-recovery-{index:032x}.bin")),
                b"x",
            )
            .unwrap();
        }
        let lock = journal::lock(recovery.path()).unwrap();
        assert!(journal::BatchReservation::begin(recovery.path(), lock, 4096, 2).is_err());
        let lock = journal::lock(recovery.path()).unwrap();
        let reservation = journal::BatchReservation::begin(recovery.path(), lock, 4096, 1).unwrap();
        assert!(journal::lock(recovery.path()).is_err());
        drop(reservation);
        assert!(journal::lock(recovery.path()).is_ok());
        assert_eq!(scan_recovery(recovery.path()).unreadable, existing);
    }

    #[cfg(windows)]
    #[test]
    fn creation_completion_is_single_use_and_retains_reservation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let pending = RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"new")).unwrap();
        let mut reservation = journal::CreationReservation::begin(&recovery, &pending).unwrap();
        let identity = RecoveryFileIdentity {
            volume: 1,
            file_id: [1; 16],
            created: 1,
        };
        let completed =
            RecoveryRecord::new_verified_creation(&root, "a.txt", b"new", identity, vec![identity])
                .unwrap();
        let path = reservation.complete(&completed).unwrap();
        assert!(path.exists());
        assert!(journal::lock(&recovery).is_err());
        assert!(reservation.complete(&completed).is_err());
        drop(reservation);
        assert!(journal::lock(&recovery).is_ok());
        assert_eq!(list_recovery(&recovery).entries.len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn creation_quota_reserves_both_records_before_mutation() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let existing = journal::MAX_RETAINED_RECORDS - 1;
        for index in 0..existing {
            std::fs::write(
                recovery.join(format!("loors-recovery-{index:032x}.bin")),
                b"x",
            )
            .unwrap();
        }
        let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let change = LifecycleChange::Create {
            relative: "a.txt".into(),
            bytes: b"new".to_vec(),
        };
        assert!(apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).is_err());
        assert!(!root.join("a.txt").exists());
        assert_eq!(scan_recovery(&recovery).unreadable, existing);
        std::fs::remove_file(recovery.join(format!("loors-recovery-{:032x}.bin", 0))).unwrap();
        let completed = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
        assert!(completed.exists());
        let inventory = scan_recovery(&recovery);
        assert_eq!(inventory.valid, 1);
        assert_eq!(inventory.creation_without_identity, 0);
        assert_eq!(inventory.unreadable, existing - 1);
        assert!(inventory.stored_bytes > (existing - 1) as u64);
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn unbound_creation_cleanup_requires_confirmation_and_preserves_live_files() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let record = RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"new")).unwrap();
        let reservation = journal::CreationReservation::begin(&recovery, &record).unwrap();
        let pending = reservation.pending.clone();
        let id = pending.file_name().unwrap().to_str().unwrap();
        std::fs::write(root.join("a.txt"), b"user").unwrap();
        assert!(discard(&recovery, id, &root, |_| panic!("active reservation")).is_err());
        drop(reservation);
        let listing = list_recovery(&recovery);
        assert_eq!(listing.inventory.creation_without_identity, 1);
        assert_eq!(listing.inventory.unbound, 1);
        assert_eq!(listing.entries[0].operation, Some("create"));
        assert!(!listing.entries[0].has_original);
        assert_eq!(
            discard(&recovery, id, &root, |_| false).unwrap(),
            "cancelled"
        );
        assert!(pending.exists());
        assert_eq!(
            discard(&recovery, id, &root, |_| true).unwrap(),
            "discarded"
        );
        assert!(!pending.exists());
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"user");
    }

    #[cfg(windows)]
    #[test]
    fn recovery_quota_never_evicts_existing_records() {
        let recovery = tempfile::tempdir().unwrap();
        for index in 0..journal::MAX_RETAINED_RECORDS {
            std::fs::write(
                recovery
                    .path()
                    .join(format!("loors-recovery-{index:032x}.bin")),
                b"x",
            )
            .unwrap();
        }
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let record = RecoveryRecord::new(Path::new("project"), &proposal, b"old").unwrap();
        assert!(journal::persist(recovery.path(), &record).is_err());
        assert_eq!(
            std::fs::read_dir(recovery.path()).unwrap().count(),
            journal::MAX_RETAINED_RECORDS + 1
        );
    }

    #[cfg(windows)]
    #[test]
    fn export_preserves_conflicts_and_never_overwrites() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        let destination = outer.path().join("export");
        for path in [&project, &recovery, &destination] {
            std::fs::create_dir(path).unwrap();
        }
        let current = project.join("a.txt");
        std::fs::write(&current, b"user edit or partial write").unwrap();
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let record =
            RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
        let journal_path = journal::persist(&recovery, &record).unwrap();
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert!(export(&recovery, id, &project, |_| panic!("project refused")).is_err());
        assert!(export(&recovery, id, &recovery, |_| panic!(
            "journal directory refused"
        ))
        .is_err());
        assert_eq!(
            export(&recovery, id, &destination, |_| false).unwrap(),
            "cancelled"
        );
        assert!(std::fs::read_dir(&destination).unwrap().next().is_none());
        assert_eq!(
            export(&recovery, id, &destination, |_| true).unwrap(),
            "exported"
        );
        let saved = std::fs::read_dir(&destination)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(&saved).unwrap(), b"old");
        std::fs::write(&saved, b"keep existing").unwrap();
        assert!(export(&recovery, id, &destination, |_| true).is_err());
        assert_eq!(std::fs::read(&saved).unwrap(), b"keep existing");
        assert_eq!(
            std::fs::read(&current).unwrap(),
            b"user edit or partial write"
        );
        assert!(journal_path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn inventory_bounds_directory_enumeration() {
        let recovery = tempfile::tempdir().unwrap();
        // One more entry than recovery_listing's enumeration bound.
        for index in 0..2049 {
            std::fs::write(recovery.path().join(format!("unrelated-{index}")), b"x").unwrap();
        }
        let result = scan_recovery(recovery.path());
        assert!(result.incomplete);
        assert_eq!(result.valid, 0);
    }

    #[test]
    fn lifecycle_recovery_distinguishes_empty_files_and_absence() {
        let creation =
            RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", None, Some(b""))
                .unwrap();
        assert!(creation.original_state().unwrap().is_none());
        assert!(creation.original_bytes().is_err());
        assert_eq!(
            creation.classify_state(None).unwrap(),
            RecoveryState::OriginalIntact
        );
        assert_eq!(
            creation.classify_state(Some(b"")).unwrap(),
            RecoveryState::ReplacementPresent
        );
        assert_eq!(
            creation.classify_state(Some(b"user edit")).unwrap(),
            RecoveryState::NeedsReview
        );

        let deletion =
            RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", Some(b""), None)
                .unwrap();
        assert_eq!(deletion.original_state().unwrap(), Some(Vec::new()));
        assert_eq!(
            deletion.classify_state(Some(b"")).unwrap(),
            RecoveryState::OriginalIntact
        );
        assert_eq!(
            deletion.classify_state(None).unwrap(),
            RecoveryState::ReplacementPresent
        );
        assert_eq!(
            deletion.classify_state(Some(b"user edit")).unwrap(),
            RecoveryState::NeedsReview
        );
        assert!(RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", None, None).is_err());
        assert!(RecoveryRecord::new_lifecycle(
            Path::new("project"),
            "a.txt",
            Some(b"a"),
            Some(b"b")
        )
        .is_err());
        assert!(RecoveryRecord::new_lifecycle(
            Path::new("project"),
            "../outside",
            None,
            Some(b"x")
        )
        .is_err());
    }

    #[test]
    fn recovery_record_versions_reject_inconsistent_absent_states_and_keep_legacy_shape() {
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"old"),
            replacement: b"new".to_vec(),
        };
        let legacy = RecoveryRecord::new(Path::new("project"), &proposal, b"old").unwrap();
        let json = serde_json::to_value(&legacy).unwrap();
        assert!(json.get("original_absent").is_none());
        assert!(json.get("replacement_absent").is_none());
        assert!(json.get("original_times").is_none());
        assert!(json.get("original_security").is_none());
        assert!(json.get("original_protected_dacl").is_none());
        assert!(json.get("created_identity").is_none());
        assert!(json.get("replacement_identity").is_none());
        assert!(json.get("replacement_directories").is_none());
        assert!(json.get("group").is_none());
        let decoded: RecoveryRecord = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(decoded.original_bytes().unwrap(), b"old");
        assert_eq!(
            decoded.classify_state(None).unwrap(),
            RecoveryState::NeedsReview
        );
        let mut malformed = json;
        malformed["original_absent"] = serde_json::json!(true);
        let record: RecoveryRecord = serde_json::from_value(malformed).unwrap();
        assert!(record.original_state().is_err());

        let mut creation =
            RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", None, Some(b"new"))
                .unwrap();
        creation.original_sha256 = digest(b"");
        assert!(creation.original_state().is_err());
        let mut deletion =
            RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", Some(b"old"), None)
                .unwrap();
        deletion.replacement_sha256 = digest(b"");
        assert!(deletion.original_state().is_err());
        deletion.replacement_sha256 = [0; 32];
        deletion.version = 3;
        assert!(deletion.original_state().is_err());
        let times = RecoveryTimes {
            created: 1,
            accessed: 2,
            modified: 3,
        };
        deletion.original_times = Some(times);
        assert_eq!(deletion.original_state().unwrap().unwrap(), b"old");
        let decoded: RecoveryRecord =
            serde_json::from_slice(&serde_json::to_vec(&deletion).unwrap()).unwrap();
        assert_eq!(decoded.original_times, Some(times));
        deletion.version = 2;
        assert!(deletion.original_state().is_err());
        deletion.version = 3;
        deletion.original_times = Some(RecoveryTimes {
            modified: u64::MAX,
            ..times
        });
        assert!(deletion.original_state().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn encrypted_lifecycle_journals_support_inspection_but_not_legacy_restore() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let project = project.canonicalize().unwrap();
        let recovery = recovery.canonicalize().unwrap();
        let record =
            RecoveryRecord::new_lifecycle(&project, "a.txt", Some(b"original"), None).unwrap();
        let journal_path = journal::persist(&recovery, &record).unwrap();
        let encrypted = std::fs::read(&journal_path).unwrap();
        let decoded = journal::decode(&encrypted).unwrap();
        assert_eq!(decoded.original_bytes().unwrap(), b"original");
        let id = journal_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        assert_eq!(
            restore_lifecycle(&recovery, id, &project, |_, _, _, _| panic!(
                "unbound legacy deletion"
            ))
            .unwrap(),
            "needs_review"
        );
        assert_eq!(
            restore(&recovery, id, &project, |_| panic!(
                "lifecycle restore not enabled"
            ))
            .unwrap(),
            "unavailable"
        );
        std::fs::write(project.join("a.txt"), b"user edit").unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
        std::fs::write(project.join("a.txt"), b"original").unwrap();
        assert_eq!(inspect(&recovery, id, &project).unwrap(), "original_intact");
        assert_eq!(std::fs::read(project.join("a.txt")).unwrap(), b"original");
    }

    #[test]
    fn recovery_does_not_confuse_later_edits_with_completed_writes() {
        let proposal = ProposedReplacement {
            relative: "a.txt".into(),
            original_sha256: digest(b"before"),
            replacement: b"after".to_vec(),
        };
        let mut record =
            RecoveryRecord::new(Path::new("trusted-project"), &proposal, b"before").unwrap();
        assert_eq!(
            record.classify(b"before").unwrap(),
            RecoveryState::OriginalIntact
        );
        assert_eq!(
            record.classify(b"after").unwrap(),
            RecoveryState::ReplacementPresent
        );
        assert_eq!(
            record.classify(b"partial-or-user-edit").unwrap(),
            RecoveryState::NeedsReview
        );
        record.original_sha256 = [0; 32];
        assert!(record.original_bytes().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn lifecycle_writer_never_overwrites_new_destinations_or_deletes_changed_files() {
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = project.canonicalize().unwrap();
        let recovery = recovery.canonicalize().unwrap();
        std::fs::write(root.join("delete.txt"), b"original").unwrap();
        let original = read_lifecycle_root(&root, &["create.txt", "delete.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let create = LifecycleChange::Create {
            relative: "create.txt".into(),
            bytes: Vec::new(),
        };
        let delete = LifecycleChange::Delete {
            relative: "delete.txt".into(),
            original_sha256: digest(b"original"),
        };
        std::fs::write(root.join("create.txt"), b"new user file").unwrap();
        assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &create).is_err());
        assert_eq!(
            std::fs::read(root.join("create.txt")).unwrap(),
            b"new user file"
        );
        std::fs::write(root.join("delete.txt"), b"user edit").unwrap();
        assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &delete).is_err());
        assert_eq!(
            std::fs::read(root.join("delete.txt")).unwrap(),
            b"user edit"
        );
        std::fs::remove_file(root.join("create.txt")).unwrap();
        std::fs::write(root.join("delete.txt"), b"original").unwrap();
        // An inaccessible journal directory prevents either mutation.
        let missing = outer.path().join("missing");
        assert!(apply_lifecycle(&root, &pinned, &missing, &original, &create).is_err());
        assert!(apply_lifecycle(&root, &pinned, &missing, &original, &delete).is_err());
        assert!(!root.join("create.txt").exists());
        assert_eq!(std::fs::read(root.join("delete.txt")).unwrap(), b"original");
        let created = apply_lifecycle(&root, &pinned, &recovery, &original, &create).unwrap();
        assert!(created.is_file());
        assert_eq!(std::fs::read(root.join("create.txt")).unwrap(), b"");
        let deleted = apply_lifecycle(&root, &pinned, &recovery, &original, &delete).unwrap();
        assert!(deleted.is_file());
        assert!(!root.join("delete.txt").exists());
        assert_eq!(
            inspect(
                &recovery,
                deleted.file_name().unwrap().to_str().unwrap(),
                &root
            )
            .unwrap(),
            "replacement_present"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires an NTFS volume supporting alternate data streams"]
    fn lifecycle_delete_refuses_unbacked_alternate_streams() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        let recovery = outer.path().join("recovery");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&recovery).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), b"main").unwrap();
        std::fs::write(root.join("a.txt:extra"), b"extra").unwrap();
        let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
        let pinned = open_native_directory(&root).unwrap();
        let delete = LifecycleChange::Delete {
            relative: "a.txt".into(),
            original_sha256: digest(b"main"),
        };
        assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &delete).is_err());
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"main");
        assert_eq!(std::fs::read(root.join("a.txt:extra")).unwrap(), b"extra");
    }

    #[cfg(windows)]
    #[test]
    fn journal_failure_prevents_project_write() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("a.txt");
        std::fs::write(&path, b"old").unwrap();
        let before = read_approved(&root, &["a.txt"]).unwrap();
        let after = ApprovedSnapshot {
            files: vec![("a.txt".into(), b"new".to_vec())],
        };
        let changes = propose(&before, after).unwrap();
        assert!(apply_approved_replacement(
            &root,
            &outer.path().join("missing"),
            &before,
            &changes[0]
        )
        .is_err());
        assert!(apply_approved_replacement(&root, &root, &before, &changes[0]).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
    }

    #[test]
    fn proposals_only_include_changed_approved_files() {
        let before = ApprovedSnapshot {
            files: vec![
                ("src/a.rs".into(), b"old".to_vec()),
                ("src/b.rs".into(), b"unchanged".to_vec()),
            ],
        };
        let after = ApprovedSnapshot {
            files: vec![
                ("src/a.rs".into(), b"new".to_vec()),
                ("src/b.rs".into(), b"unchanged".to_vec()),
            ],
        };
        let proposed = propose(&before, after).unwrap();
        assert_eq!(proposed.len(), 1);
        assert_eq!(proposed[0].relative, "src/a.rs");
        assert_eq!(proposed[0].replacement, b"new");
        assert!(verify_originals(&proposed, &before).is_ok());
        let conflict = ApprovedSnapshot {
            files: vec![("src/a.rs".into(), b"user edit".to_vec())],
        };
        assert!(verify_originals(&proposed, &conflict).is_err());
        let missing = ApprovedSnapshot { files: vec![] };
        assert!(verify_originals(&proposed, &missing).is_err());
    }

    #[test]
    fn proposals_reject_new_missing_or_reordered_files() {
        let before = ApprovedSnapshot {
            files: vec![("a.rs".into(), b"old".to_vec())],
        };
        for files in [
            vec![],
            vec![("b.rs".into(), b"new".to_vec())],
            vec![
                ("a.rs".into(), b"new".to_vec()),
                ("b.rs".into(), b"x".to_vec()),
            ],
        ] {
            assert!(propose(&before, ApprovedSnapshot { files }).is_err());
        }
    }

    #[test]
    fn stages_only_approved_bytes_and_never_reuses_directory() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let original = outside.path().join("main.rs");
        std::fs::write(&original, b"original").unwrap();
        let files = [ApprovedFile {
            relative: "src/main.rs",
            bytes: b"approved",
        }];
        stage(dir.path(), &files).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("src/main.rs")).unwrap(),
            b"approved"
        );
        assert_eq!(std::fs::read(&original).unwrap(), b"original");
        assert!(stage(dir.path(), &files).is_err());
    }
}
