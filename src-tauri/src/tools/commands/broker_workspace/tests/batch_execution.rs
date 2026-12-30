//! Recovering several changes at once.

#[cfg_attr(not(windows), allow(unused_imports))]
use super::*;

#[cfg(windows)]
#[test]
pub(super) fn inventory_is_read_only_and_distinguishes_invalid_records() {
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
    assert!(listing
        .entries
        .iter()
        .any(|entry| entry.relative.as_deref() == Some("a.txt") && entry.status == "unverified"));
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
pub(super) fn inspect_recovery_checks_only_selected_project_and_never_writes() {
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
    let record = RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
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
pub(super) fn restore_requires_confirmation_and_preserves_later_edits() {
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
pub(super) fn lifecycle_writer_rejects_same_content_file_substitution_and_parent_replacement() {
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
    let snapshot = read_lifecycle_root(&root, &["a.txt", "b.txt", "src/new.txt"], true).unwrap();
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
pub(super) fn batch_execution_stops_after_first_failed_inverse() {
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
pub(super) fn batch_execution_rechecks_approval_and_retains_source_records() {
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
pub(super) fn batch_preflight_is_read_only_and_refuses_conflicts_or_missing_records() {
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
pub(super) fn lifecycle_group_is_persisted_before_each_mutation() {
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
    let mut record = RecoveryRecord::new_lifecycle(&root, "other.txt", None, Some(b"x")).unwrap();
    group.ordinal = 4;
    record.group = Some(group);
    assert!(record.original_state().is_err());
}

#[cfg(windows)]
#[test]
pub(super) fn unified_recovery_dispatch_uses_authenticated_operation() {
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
