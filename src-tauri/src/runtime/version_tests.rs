//! Updating a runtime and going back to an earlier version.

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

/// A ZIP with a llama-server that contains `content`.
fn release_zip(content: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let name = if cfg!(target_os = "windows") {
        "build/llama-server.exe"
    } else {
        "build/llama-server"
    };
    zip.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(content.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// Serves `body`, announcing `length` bytes, and returns the asset that points at it.
async fn published(body: Vec<u8>, length: usize, digest: Option<String>) -> GithubAsset {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/a.zip", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0u8; 2048];
        let _ = socket.read(&mut buffer).await;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(&body).await;
    });
    GithubAsset {
        name: "a.zip".into(),
        browser_download_url: url,
        size: length as u64,
        digest,
    }
}

async fn update(base: &Path, asset: GithubAsset) -> Result<RuntimeInstallInfo, String> {
    prepare_release(
        base,
        &reqwest::Client::new(),
        "b200",
        &[asset],
        RuntimeBackendKind::Vulkan,
        false,
        &|_| {},
    )
    .await?
    .activate()
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

#[tokio::test]
async fn an_update_that_fails_leaves_the_installed_version_active() {
    let zip = release_zip("new");
    let length = zip.len();
    let cut = published(zip[..length / 2].to_vec(), length, None).await;
    let damaged = published(zip, length, Some(sha256(b"something else"))).await;
    let not_a_zip = published(b"oops".to_vec(), 4, None).await;
    for asset in [cut, damaged, not_a_zip] {
        let base = tempfile::tempdir().unwrap();
        install(base.path(), "b100");
        assert!(update(base.path(), asset).await.is_err());
        let active = read_manifest(&base.path().join("vulkan")).unwrap();
        assert_eq!(active.version, "b100");
        assert_eq!(fs::read_to_string(&active.binary_path).unwrap(), "b100");
        assert_eq!(
            fs::read_dir(base.path()).unwrap().count(),
            1,
            "nothing half-installed is left behind"
        );
    }
}

#[tokio::test]
async fn an_update_replaces_the_active_version_and_archives_the_old_one() {
    let base = tempfile::tempdir().unwrap();
    install(base.path(), "b100");
    let zip = release_zip("new");
    let asset = published(zip.clone(), zip.len(), Some(sha256(&zip))).await;
    let info = update(base.path(), asset).await.unwrap();
    assert_eq!(info.version, "b200");
    assert!(Path::new(&info.binary_path).starts_with(base.path().join("vulkan")));
    assert_eq!(fs::read_to_string(&info.binary_path).unwrap(), "new");
    assert_eq!(
        read_manifest(&base.path().join("vulkan")).unwrap().version,
        "b200"
    );
    assert!(archive_dir(base.path(), &RuntimeBackendKind::Vulkan)
        .join("b100")
        .is_dir());
}

#[test]
fn archived_versions_are_listed_where_they_are_now() {
    let base = tempfile::tempdir().unwrap();
    let kind = RuntimeBackendKind::Vulkan;
    install(base.path(), "b100");
    // The Linux and macOS packages carry a folder named after the version, so nothing of the
    // new one is where the manifest of the old one says.
    let active = base.path().join("vulkan");
    let mut info = read_manifest(&active).unwrap();
    let inner = active.join("llama-b100");
    fs::create_dir(&inner).unwrap();
    fs::rename(&info.binary_path, inner.join(SERVER_BINARY)).unwrap();
    info.binary_path = inner.join(SERVER_BINARY).to_string_lossy().into();
    fs::write(
        active.join("manifest.json"),
        serde_json::to_string(&info).unwrap(),
    )
    .unwrap();
    archive_installed(base.path(), &kind).unwrap();
    install(base.path(), "b200");

    let listed = archived_versions(base.path(), &kind);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].version, "b100");
    assert!(Path::new(&listed[0].binary_path).is_file());
    let back = activate_in(base.path(), kind, "b100", false).unwrap();
    assert_eq!(fs::read_to_string(&back.binary_path).unwrap(), "b100");
}

#[test]
fn the_version_just_replaced_is_kept_even_if_it_is_the_oldest() {
    let base = tempfile::tempdir().unwrap();
    let kind = RuntimeBackendKind::Vulkan;
    for version in ["b2", "b3"] {
        install(base.path(), version);
        archive_installed(base.path(), &kind).unwrap();
    }
    // Someone went back to b1 because the newer ones were worse for them, and now updates.
    install(base.path(), "b1");
    archive_installed(base.path(), &kind).unwrap();
    let left: Vec<String> = archived_versions(base.path(), &kind)
        .into_iter()
        .map(|item| item.version)
        .collect();
    assert_eq!(left, ["b3", "b1"]);
}

#[test]
fn a_version_that_cannot_take_its_place_leaves_the_current_one() {
    let base = tempfile::tempdir().unwrap();
    let kind = RuntimeBackendKind::Vulkan;
    install(base.path(), "b100");
    assert!(put_in_place(base.path(), &kind, &base.path().join("missing")).is_err());
    let active = read_manifest(&base.path().join("vulkan")).unwrap();
    assert_eq!(active.version, "b100");
    assert!(Path::new(&active.binary_path).is_file());
}
