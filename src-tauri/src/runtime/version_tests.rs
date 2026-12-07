use super::*;
use crate::headless::RuntimeBackendKind;
use std::fs;
use std::path::Path;

fn install(base: &Path, version: &str) {
    let dir = base.join("vulkan");
    fs::create_dir_all(&dir).unwrap();
    let binary = dir.join(if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    });
    fs::write(&binary, version).unwrap();
    let info = RuntimeInstallInfo {
        backend: RuntimeBackendKind::Vulkan,
        version: version.into(),
        binary_path: binary.to_string_lossy().into(),
        asset_name: "a.zip".into(),
    };
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string(&info).unwrap(),
    )
    .unwrap();
}

#[test]
fn an_update_keeps_the_previous_version_and_it_can_be_made_active_again() {
    let base = tempfile::tempdir().unwrap();
    install(base.path(), "b100");
    archive_installed(base.path(), &RuntimeBackendKind::Vulkan).unwrap();
    install(base.path(), "b200");
    assert!(archive_dir(base.path(), &RuntimeBackendKind::Vulkan)
        .join("b100")
        .is_dir());

    let back = activate_in(base.path(), RuntimeBackendKind::Vulkan, "b100", false).unwrap();
    assert_eq!(back.version, "b100");
    assert_eq!(fs::read_to_string(&back.binary_path).unwrap(), "b100");
    assert!(back
        .binary_path
        .starts_with(&*base.path().join("vulkan").to_string_lossy()));
    assert!(
        archive_dir(base.path(), &RuntimeBackendKind::Vulkan)
            .join("b200")
            .is_dir(),
        "the newer one is not lost"
    );
}

#[test]
fn the_active_version_is_never_offered_as_another_one_to_switch_to() {
    let base = tempfile::tempdir().unwrap();
    let kind = RuntimeBackendKind::Vulkan;
    // Updating to a release that is already installed archives it before installing it again.
    install(base.path(), "b200");
    archive_installed(base.path(), &kind).unwrap();
    install(base.path(), "b200");
    assert!(archive_dir(base.path(), &kind).join("b200").is_dir());
    drop_archived_copy_of_active(base.path(), &kind);
    assert!(!archive_dir(base.path(), &kind).join("b200").exists());
}

#[test]
fn an_older_version_can_be_chosen_even_when_the_archive_is_full() {
    let base = tempfile::tempdir().unwrap();
    let kind = RuntimeBackendKind::Vulkan;
    for version in ["b1", "b2", "b3"] {
        install(base.path(), version);
        archive_installed(base.path(), &kind).unwrap();
    }
    install(base.path(), "b4");
    // b1 was pruned; b2 and b3 are kept. Choosing the oldest kept one must work, and the
    // version it replaces must still be there to go back to.
    let back = activate_in(base.path(), kind.clone(), "b2", false).unwrap();
    assert_eq!(back.version, "b2");
    let mut left: Vec<String> = fs::read_dir(archive_dir(base.path(), &kind))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    left.sort();
    assert_eq!(left, vec!["b3", "b4"]);
}

#[test]
fn only_the_newest_old_versions_are_kept_and_odd_names_are_refused() {
    let base = tempfile::tempdir().unwrap();
    for version in ["b1", "b2", "b3", "b4"] {
        install(base.path(), version);
        archive_installed(base.path(), &RuntimeBackendKind::Vulkan).unwrap();
    }
    let mut left: Vec<String> = fs::read_dir(archive_dir(base.path(), &RuntimeBackendKind::Vulkan))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    left.sort();
    assert_eq!(left, vec!["b3", "b4"]);
    assert!(activate_in(base.path(), RuntimeBackendKind::Vulkan, "../x", false).is_err());
    assert!(activate_in(base.path(), RuntimeBackendKind::Vulkan, "b1", false).is_err());
}
