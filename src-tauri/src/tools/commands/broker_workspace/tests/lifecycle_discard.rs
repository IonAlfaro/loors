//! Discarding records, their quota and exports.

use super::*;

#[cfg(windows)]
#[test]
pub(super) fn lifecycle_discard_never_deletes_project_files() {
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
pub(super) fn batch_quota_reserves_every_required_slot_without_eviction() {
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
pub(super) fn creation_completion_is_single_use_and_retains_reservation() {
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
pub(super) fn creation_quota_reserves_both_records_before_mutation() {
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
pub(super) fn unbound_creation_cleanup_requires_confirmation_and_preserves_live_files() {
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
pub(super) fn recovery_quota_never_evicts_existing_records() {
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
pub(super) fn export_preserves_conflicts_and_never_overwrites() {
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
    let record = RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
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
pub(super) fn inventory_bounds_directory_enumeration() {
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
pub(super) fn lifecycle_recovery_distinguishes_empty_files_and_absence() {
    let creation =
        RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", None, Some(b"")).unwrap();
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
        RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", Some(b""), None).unwrap();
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
    assert!(
        RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", Some(b"a"), Some(b"b"))
            .is_err()
    );
    assert!(
        RecoveryRecord::new_lifecycle(Path::new("project"), "../outside", None, Some(b"x"))
            .is_err()
    );
}

#[test]
pub(super) fn recovery_record_versions_reject_inconsistent_absent_states_and_keep_legacy_shape() {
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
        RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", None, Some(b"new")).unwrap();
    creation.original_sha256 = digest(b"");
    assert!(creation.original_state().is_err());
    let mut deletion =
        RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", Some(b"old"), None).unwrap();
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
pub(super) fn encrypted_lifecycle_journals_support_inspection_but_not_legacy_restore() {
    let outer = tempfile::tempdir().unwrap();
    let project = outer.path().join("project");
    let recovery = outer.path().join("recovery");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&recovery).unwrap();
    let project = project.canonicalize().unwrap();
    let recovery = recovery.canonicalize().unwrap();
    let record = RecoveryRecord::new_lifecycle(&project, "a.txt", Some(b"original"), None).unwrap();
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
pub(super) fn recovery_does_not_confuse_later_edits_with_completed_writes() {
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
pub(super) fn lifecycle_writer_never_overwrites_new_destinations_or_deletes_changed_files() {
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
pub(super) fn lifecycle_delete_refuses_unbacked_alternate_streams() {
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
pub(super) fn journal_failure_prevents_project_write() {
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
    assert!(
        apply_approved_replacement(&root, &outer.path().join("missing"), &before, &changes[0])
            .is_err()
    );
    assert!(apply_approved_replacement(&root, &root, &before, &changes[0]).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
}

#[test]
pub(super) fn proposals_only_include_changed_approved_files() {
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
pub(super) fn proposals_reject_new_missing_or_reordered_files() {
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
pub(super) fn stages_only_approved_bytes_and_never_reuses_directory() {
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
