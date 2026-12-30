//! Undoing creations, deletions and replacements.

use super::*;

#[cfg(windows)]
#[test]
pub(super) fn replacement_recovery_rejects_recreated_file_and_project_directory() {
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
pub(super) fn lifecycle_restore_deleted_file_never_overwrites_a_new_file() {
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
pub(super) fn lifecycle_recovery_rejects_recreated_parent_even_with_original_file() {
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
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong parent")).unwrap(),
            "needs_review"
        );
    }
    assert!(!parent.join("deleted.txt").exists());
    assert_eq!(std::fs::read(parent.join("created.txt")).unwrap(), b"new");
}

#[cfg(windows)]
#[test]
pub(super) fn lifecycle_deletion_restores_native_timestamps() {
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
pub(super) fn protected_dacl_records_reject_unprotected_or_unrelated_security() {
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
pub(super) fn protected_deletion_record_requires_matching_dacl_metadata() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().canonicalize().unwrap();
    let pinned = open_native_directory(&root).unwrap();
    let times = RecoveryTimes {
        created: 132537600000000000,
        accessed: 132538464000000000,
        modified: 132539328000000000,
    };
    let mut record = RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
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
pub(super) fn native_dacl_validation_rejects_non_dacl_sections_before_creation() {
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
pub(super) fn lifecycle_recreates_protected_dacl_before_content() {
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
pub(super) fn lifecycle_recovery_rejects_mismatched_security_before_writing() {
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
    let mut record = RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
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
pub(super) fn lifecycle_undo_empty_creation_preserves_edits_and_records_inverse() {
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
pub(super) fn lifecycle_undo_rejects_identical_content_from_a_different_file() {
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
pub(super) fn discard_preserves_conflicts_and_requires_confirmation() {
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
    let record = RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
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
pub(super) fn lifecycle_discard_preserves_deleted_backup_until_restored() {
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
pub(super) fn discard_cannot_remove_a_record_during_batch_reservation() {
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
