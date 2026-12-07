#![allow(unused_imports)]

use super::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::Path;

pub(in super::super) fn propose(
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
pub(in super::super) fn proposals_from_wire(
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
pub(in super::super) fn verify_originals(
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
pub(super) struct RecoveryRecord {
    pub(super) version: u32,
    pub(super) project: String,
    pub(super) relative: String,
    pub(super) original_sha256: [u8; 32],
    pub(super) replacement_sha256: [u8; 32],
    pub(super) original_base64: String,
    // Missing and empty files are distinct. Version 1 records omit
    // both flags; version 2 permits exactly one absent endpoint.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) original_absent: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) replacement_absent: bool,
    // Version 3 deletion records preserve native file timestamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) original_times: Option<RecoveryTimes>,
    // Version 4 also retains the security descriptor returned by the
    // operating system. Never pass decoded journal bytes to native APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) original_security: Option<String>,
    // Version 5 adds an OS-generated SDDL representation of a
    // protected DACL. Decoded binary descriptors remain comparison-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) original_protected_dacl: Option<String>,
    // Version 6 identifies a successfully created native file object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) created_identity: Option<RecoveryFileIdentity>,
    // Version 7 binds in-place replacement to the actual file and
    // every directory from the approved project root to its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replacement_identity: Option<RecoveryFileIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replacement_directories: Option<Vec<RecoveryFileIdentity>>,
    // Optional association with an agent review batch. This is metadata
    // only, not authorization to apply or undo the entire batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) group: Option<RecoveryGroup>,
    // Source journal for an inverse performed by a batch. This link
    // is persisted inside DPAPI, never accepted from the renderer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) inverse_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct RecoveryGroup {
    pub(in super::super) id: String,
    pub(in super::super) ordinal: usize,
    pub(in super::super) proposed: usize,
}

impl RecoveryGroup {
    pub(super) fn validate(&self) -> io::Result<()> {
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
pub(super) struct RecoveryFileIdentity {
    pub(super) volume: u64,
    pub(super) file_id: [u8; 16],
    pub(super) created: u64,
}

impl RecoveryFileIdentity {
    pub(super) fn validate(&self) -> io::Result<()> {
        if self.file_id == [0; 16] || self.created == 0 || self.created > i64::MAX as u64 {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) fn validate_protected_dacl(sddl: &str) -> io::Result<()> {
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

pub(super) const MAX_RECOVERY_SECURITY_BYTES: usize = 128 * 1024;

pub(super) fn decode_recovery_security(encoded: &str) -> io::Result<Vec<u8>> {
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
pub(super) struct RecoveryTimes {
    pub(super) created: u64,
    pub(super) accessed: u64,
    pub(super) modified: u64,
}

impl RecoveryTimes {
    pub(super) fn validate(&self) -> io::Result<()> {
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

pub(super) fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecoveryState {
    OriginalIntact,
    ReplacementPresent,
    NeedsReview,
}

impl RecoveryRecord {
    pub(super) fn new(
        project: &Path,
        proposal: &ProposedReplacement,
        before: &[u8],
    ) -> io::Result<Self> {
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

    pub(super) fn new_lifecycle(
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
    pub(super) fn new_timed_deletion(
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
    pub(super) fn new_secured_deletion(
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
    pub(super) fn new_protected_deletion(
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
    pub(super) fn new_verified_creation(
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
    pub(super) fn new_verified_replacement(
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

    pub(super) fn original_state(&self) -> io::Result<Option<Vec<u8>>> {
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

    pub(super) fn original_bytes(&self) -> io::Result<Vec<u8>> {
        self.original_state()?.ok_or_else(invalid)
    }

    pub(super) fn classify(&self, current: &[u8]) -> io::Result<RecoveryState> {
        self.classify_state(Some(current))
    }

    pub(super) fn classify_state(&self, current: Option<&[u8]>) -> io::Result<RecoveryState> {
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

pub(super) fn recovery_filename(name: &str) -> bool {
    name.strip_prefix("loors-recovery-")
        .and_then(|n| n.strip_suffix(".bin"))
        .is_some_and(|nonce| {
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}
