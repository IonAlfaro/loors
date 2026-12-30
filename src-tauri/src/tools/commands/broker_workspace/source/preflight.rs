//! Checks a recovery completely before it changes anything.

use super::*;

// Open a bounded journal by validated ID and keep its handle alive
// throughout the operation. Do not follow paths from its payload.
pub(in crate::tools::commands::broker_workspace) fn open_recovery_record(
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
pub(in crate::tools::commands) fn preflight_recovery_batch(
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
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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

pub(in crate::tools::commands::broker_workspace) fn preflight_locked(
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
                let (_, directory, journal, _) = open_recovery_record(recovery, &ids[0], false)?;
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
            restored_sha256: (!record.original_absent).then(|| hex::encode(record.original_sha256)),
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
pub(in crate::tools::commands::broker_workspace) fn verify_completed_inverse(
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
        // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the
        // all-zero bit pattern is valid.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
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
pub(in crate::tools::commands) fn execute_recovery_batch(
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
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
    let mut reservation = match journal::BatchReservation::begin(&recovery, lock, bytes, slots) {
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
pub(in crate::tools::commands) fn inspect_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
) -> io::Result<&'static str> {
    if !selected_project.is_absolute() {
        return Err(invalid());
    }
    let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
pub(in crate::tools::commands) fn restore_recovery(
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
pub(in crate::tools::commands) fn restore_any_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    restore_any_reserved(directory, id, selected_project, confirm, None)
}
