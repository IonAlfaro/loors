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
mod journal;

#[cfg(windows)]
mod source;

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
mod tests;
