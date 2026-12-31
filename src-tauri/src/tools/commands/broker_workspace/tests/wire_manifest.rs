//! The manifest of proposed changes and its approval.

use super::*;

// Native snapshots may pin files and directories without delete
// sharing. Windows then refuses the substitution outright, which is a
// stronger guarantee than detecting it afterwards.
#[cfg(windows)]
pub(super) fn substitution_blocked(result: io::Result<()>) -> bool {
    match result {
        Ok(()) => false,
        Err(error) if error.raw_os_error() == Some(32) => true,
        Err(error) => panic!("unexpected substitution failure: {error}"),
    }
}

#[test]
pub(super) fn lifecycle_distinguishes_empty_creation_deletion_and_replacement() {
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
pub(super) fn lifecycle_rejects_missing_unapproved_and_case_aliased_paths() {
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
pub(super) fn lifecycle_authorization_precedes_source_reads_and_supports_absent_names() {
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
pub(super) fn native_lifecycle_snapshot_requires_verified_existing_parents() {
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
pub(super) fn native_lifecycle_snapshot_does_not_treat_dangling_links_as_absent() {
    use std::os::windows::fs::symlink_file;
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().canonicalize().unwrap();
    symlink_file(root.join("missing.txt"), root.join("link.txt")).unwrap();
    assert!(read_lifecycle_root(&root, &["link.txt"], true).is_err());
}

#[test]
pub(super) fn lifecycle_staging_preserves_absence_without_placeholder_files() {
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
pub(super) fn returned_proposals_are_bound_to_exact_original_names_and_bytes() {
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
pub(super) fn wire_manifest_roundtrips_binary_and_empty_files() {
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
pub(super) fn wire_manifest_rejects_truncation_tampering_and_trailing_data() {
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
pub(super) fn wire_manifest_revalidates_paths_and_collisions_after_decoding() {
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
pub(super) fn rejects_unsafe_or_ambiguous_windows_paths() {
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
pub(super) fn validates_limits_before_creating_files() {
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
pub(super) fn snapshot_authorization_precedes_source_reads_and_respects_cancellation() {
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
pub(super) fn native_readonly_tools_never_follow_links_or_secret_paths() {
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
pub(super) fn approved_source_rejects_hard_links_and_missing_files() {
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
pub(super) fn approved_source_rejects_reparse_points() {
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
pub(super) fn verified_writer_truncates_and_refuses_wrong_path_or_oversized_input() {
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
pub(super) fn replacement_rechecks_live_content_and_preserves_unapproved_files() {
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
pub(super) fn replacement_refuses_existing_handles_and_hard_links() {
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
pub(super) fn recovery_names_are_exact_and_cannot_escape_directory() {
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
fn the_folder_that_the_installer_made_is_used() {
    let (base, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(base.path().join("Loors")).unwrap();
    let project = project.path().canonicalize().unwrap();
    let (folder, _open) = prepare_recovery_directory(base.path(), &project).unwrap();
    assert!(folder.ends_with("Loors\\appcontainer-recovery"));
    assert!(prepare_recovery_directory(base.path(), &folder).is_err());
}
