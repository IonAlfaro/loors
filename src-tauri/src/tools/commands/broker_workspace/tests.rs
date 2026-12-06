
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
    assert!(
        prepare_authorized_lifecycle(root.path(), &unsafe_names, &cancelled, |_, _| panic!(
            "unsafe name must not reach approval"
        ))
        .is_err()
    );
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
    let snapshot = read_lifecycle_root(&root, &["src/missing.txt", "src/empty.txt"], true).unwrap();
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
    let proposals = proposals_from_wire(&original, &encode_wire(&replacement).unwrap()).unwrap();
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
    let mut record = RecoveryRecord::new_lifecycle(&root, "other.txt", None, Some(b"x")).unwrap();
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
            restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong parent")).unwrap(),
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
fn encrypted_lifecycle_journals_support_inspection_but_not_legacy_restore() {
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
    assert!(
        apply_approved_replacement(&root, &outer.path().join("missing"), &before, &changes[0])
            .is_err()
    );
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
