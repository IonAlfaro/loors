//! Where the `llama.cpp` runtimes are, which one is active and the versions kept.

use super::releases::{find_file_recursive, put_in_place, select_release_assets};
use crate::hardware::{detect_hardware_profile, RuntimeBackendKind};
use crate::ignored::LogFailure;
use serde::{Deserialize, Serialize};
use std::fs::{self};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const GITHUB_RELEASES_URL: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInstallInfo {
    pub backend: RuntimeBackendKind,
    pub version: String,
    pub binary_path: String,
    pub asset_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatusSnapshot {
    pub install_dir: String,
    pub installed: Vec<RuntimeInstallInfo>,
    #[serde(default)]
    pub custom_binary_path: Option<String>,
    /// The installed backend "Auto" runs on: the one recommended for this hardware when it is
    /// installed, otherwise the first installed one.
    #[serde(default)]
    pub auto_backend: Option<RuntimeBackendKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(super) struct CustomRuntimeConfig {
    pub(super) binary_path: String,
}

pub(super) fn custom_runtime_config_path() -> PathBuf {
    crate::paths::loors_data_dir().join("runtime_custom.json")
}

pub fn load_custom_runtime_path() -> Option<String> {
    let raw = fs::read_to_string(custom_runtime_config_path()).ok()?;
    let cfg: CustomRuntimeConfig = serde_json::from_str(&raw).ok()?;
    let trimmed = cfg.binary_path.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn save_custom_runtime_path(path: &str, spanish: bool) -> Result<(), String> {
    let trimmed = path.trim();
    if !trimmed.is_empty() && !Path::new(trimmed).is_file() {
        return Err(if spanish {
            format!("El binario especificado no existe: {trimmed}")
        } else {
            format!("The specified binary does not exist: {trimmed}")
        });
    }
    let cfg_path = custom_runtime_config_path();
    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create the configuration folder: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&CustomRuntimeConfig {
        binary_path: trimmed.to_string(),
    })
    .map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&cfg_path, json.as_bytes())
        .map_err(|e| format!("Could not save the custom runtime: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeDownloadEvent {
    pub backend: RuntimeBackendKind,
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f32>,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct GithubRelease {
    pub(super) tag_name: String,
    #[serde(default)]
    pub(super) draft: bool,
    pub(super) assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct GithubAsset {
    pub(super) name: String,
    pub(super) browser_download_url: String,
    pub(super) size: u64,
    /// `sha256:<hex>`, as GitHub computed it when the file was uploaded.
    #[serde(default)]
    pub(super) digest: Option<String>,
}

pub(super) const SERVER_BINARY: &str = if cfg!(target_os = "windows") {
    "llama-server.exe"
} else {
    "llama-server"
};

pub fn runtimes_base_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("runtimes")
}

pub fn backend_key(backend: &RuntimeBackendKind) -> &'static str {
    match backend {
        RuntimeBackendKind::Auto => "auto",
        RuntimeBackendKind::Cuda => "cuda",
        RuntimeBackendKind::Vulkan => "vulkan",
        RuntimeBackendKind::Rocm => "rocm",
        RuntimeBackendKind::Metal => "metal",
        RuntimeBackendKind::Cpu => "cpu",
    }
}

pub fn resolve_backend(requested: RuntimeBackendKind) -> RuntimeBackendKind {
    if requested == RuntimeBackendKind::Auto {
        detect_hardware_profile().recommended_backend
    } else {
        requested
    }
}

pub fn get_runtime_status() -> RuntimeStatusSnapshot {
    let base = runtimes_base_dir();
    let mut installed = Vec::new();

    for kind in [
        RuntimeBackendKind::Cuda,
        RuntimeBackendKind::Vulkan,
        RuntimeBackendKind::Rocm,
        RuntimeBackendKind::Metal,
        RuntimeBackendKind::Cpu,
    ] {
        let manifest_path = base.join(backend_key(&kind)).join("manifest.json");
        if let Ok(raw) = fs::read_to_string(&manifest_path) {
            if let Ok(info) = serde_json::from_str::<RuntimeInstallInfo>(&raw) {
                if Path::new(&info.binary_path).exists() {
                    installed.push(info);
                }
            }
        }
    }

    let recommended = resolve_backend(RuntimeBackendKind::Auto);
    let auto_backend = installed
        .iter()
        .find(|i| i.backend == recommended)
        .or_else(|| installed.first())
        .map(|i| i.backend.clone());
    RuntimeStatusSnapshot {
        install_dir: base.to_string_lossy().to_string(),
        installed,
        custom_binary_path: load_custom_runtime_path(),
        auto_backend,
    }
}

pub fn find_installed_binary(requested: RuntimeBackendKind) -> Option<RuntimeInstallInfo> {
    if let Some(custom_path) = load_custom_runtime_path() {
        if Path::new(&custom_path).is_file() {
            let asset_name = Path::new(&custom_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("custom-runtime")
                .to_string();
            return Some(RuntimeInstallInfo {
                backend: resolve_backend(requested),
                version: "custom".to_string(),
                binary_path: custom_path,
                asset_name,
            });
        }
    }
    let resolved = resolve_backend(requested);
    let status = get_runtime_status();
    status
        .installed
        .iter()
        .find(|i| i.backend == resolved)
        .cloned()
        .or_else(|| status.installed.into_iter().next())
}

pub fn uninstall_runtime(backend: RuntimeBackendKind, spanish: bool) -> Result<(), String> {
    let resolved = resolve_backend(backend);
    let dir = runtimes_base_dir().join(backend_key(&resolved));
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| {
            if spanish {
                format!("Could not delete the runtime: {e}")
            } else {
                format!("Could not remove the runtime: {e}")
            }
        })?;
    }
    Ok(())
}

/// Older versions kept per backend, newest first.
pub(super) const KEPT_VERSIONS: usize = 2;

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeVersion {
    pub backend: RuntimeBackendKind,
    pub version: String,
    pub binary_path: String,
    /// The version `llama-server` is started from.
    pub active: bool,
}

pub(super) fn archive_dir(base: &Path, backend: &RuntimeBackendKind) -> PathBuf {
    base.join("_archive").join(backend_key(backend))
}

pub(super) fn valid_version_name(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(super) fn read_manifest(dir: &Path) -> Option<RuntimeInstallInfo> {
    serde_json::from_str(&fs::read_to_string(dir.join("manifest.json")).ok()?).ok()
}

/// Moves the installed version of `backend` into the archive (or deletes it when it has no
/// readable version), then keeps `KEPT_VERSIONS` archived ones: that one, which is the way back
/// from the change, and the newest of the others.
pub(super) fn archive_installed(base: &Path, backend: &RuntimeBackendKind) -> Result<(), String> {
    let active = base.join(backend_key(backend));
    let mut just_archived = None;
    if active.exists() {
        match read_manifest(&active)
            .map(|m| m.version)
            .filter(|v| valid_version_name(v))
        {
            Some(version) => {
                let destination = archive_dir(base, backend).join(&version);
                if destination.exists() {
                    fs::remove_dir_all(&destination).map_err(|e| e.to_string())?;
                }
                fs::create_dir_all(archive_dir(base, backend)).map_err(|e| e.to_string())?;
                fs::rename(&active, &destination).map_err(|e| e.to_string())?;
                just_archived = Some(destination);
            }
            None => fs::remove_dir_all(&active).map_err(|e| e.to_string())?,
        }
    }
    let mut kept: Vec<(u64, PathBuf)> = fs::read_dir(archive_dir(base, backend))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            (
                build_number(&entry.file_name().to_string_lossy()).unwrap_or(0),
                entry.path(),
            )
        })
        .collect();
    kept.sort_by_key(|(build, path)| {
        std::cmp::Reverse((just_archived.as_ref() == Some(path), *build))
    });
    for (_, path) in kept.into_iter().skip(KEPT_VERSIONS) {
        let _ = fs::remove_dir_all(path);
    }
    Ok(())
}

/// An archived copy of the version that is active is a leftover (reinstalling the same release
/// archives it first): it would be offered as "another version" to switch to.
pub(super) fn drop_archived_copy_of_active(base: &Path, backend: &RuntimeBackendKind) {
    let Some(active) = read_manifest(&base.join(backend_key(backend))) else {
        return;
    };
    if valid_version_name(&active.version) {
        let _ = fs::remove_dir_all(archive_dir(base, backend).join(&active.version));
    }
}

/// Every installed version: the active one of each backend and the archived ones.
pub fn list_runtime_versions() -> Vec<RuntimeVersion> {
    let base = runtimes_base_dir();
    for kind in [
        RuntimeBackendKind::Cuda,
        RuntimeBackendKind::Vulkan,
        RuntimeBackendKind::Rocm,
        RuntimeBackendKind::Metal,
        RuntimeBackendKind::Cpu,
    ] {
        drop_archived_copy_of_active(&base, &kind);
    }
    let mut versions: Vec<RuntimeVersion> = get_runtime_status()
        .installed
        .into_iter()
        .map(|info| RuntimeVersion {
            backend: info.backend,
            version: info.version,
            binary_path: info.binary_path,
            active: true,
        })
        .collect();
    for kind in [
        RuntimeBackendKind::Cuda,
        RuntimeBackendKind::Vulkan,
        RuntimeBackendKind::Rocm,
        RuntimeBackendKind::Metal,
        RuntimeBackendKind::Cpu,
    ] {
        versions.extend(archived_versions(&base, &kind));
    }
    versions
}

/// The archived versions of a backend, newest first. Their manifest still says where they ran
/// from when they were the active one, so the binary is looked for where it is now.
pub(super) fn archived_versions(base: &Path, backend: &RuntimeBackendKind) -> Vec<RuntimeVersion> {
    let mut archived: Vec<RuntimeVersion> = fs::read_dir(archive_dir(base, backend))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let info = read_manifest(&entry.path())?;
            let name = entry.file_name().to_string_lossy().to_string();
            let binary = find_file_recursive(&entry.path(), SERVER_BINARY)?;
            (info.version == name).then(|| RuntimeVersion {
                backend: backend.clone(),
                version: name,
                binary_path: binary.to_string_lossy().to_string(),
                active: false,
            })
        })
        .collect();
    archived.sort_by_key(|item| std::cmp::Reverse(build_number(&item.version)));
    archived
}

/// Makes an archived version the active one; the current one takes its place in the archive.
pub fn activate_runtime_version(
    backend: RuntimeBackendKind,
    version: &str,
    spanish: bool,
) -> Result<RuntimeInstallInfo, String> {
    activate_in(&runtimes_base_dir(), backend, version, spanish)
}

pub(super) fn activate_in(
    base: &Path,
    backend: RuntimeBackendKind,
    version: &str,
    spanish: bool,
) -> Result<RuntimeInstallInfo, String> {
    let message = |es: &str, en: &str| {
        if spanish {
            es.to_string()
        } else {
            en.to_string()
        }
    };
    if !valid_version_name(version) {
        return Err(message(
            "Invalid runtime version.",
            "Invalid runtime version.",
        ));
    }
    let backend = resolve_backend(backend);
    let source = archive_dir(base, &backend).join(version);
    let Some(mut info) = read_manifest(&source) else {
        return Err(message(
            "That version is no longer saved.",
            "That version is no longer stored.",
        ));
    };
    let binary = find_file_recursive(&source, SERVER_BINARY).ok_or_else(|| {
        message(
            "The saved version does not contain llama-server.",
            "The stored version has no llama-server.",
        )
    })?;
    let relative = binary.strip_prefix(&source).map_err(|e| e.to_string())?;
    let active = base.join(backend_key(&backend));
    info.binary_path = active.join(relative).to_string_lossy().to_string();
    let raw = serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&source.join("manifest.json"), raw.as_bytes())
        .map_err(|e| e.to_string())?;
    // Take the chosen version out of the archive first: setting the current one aside prunes the
    // archive to its newest entries, and an older version would be deleted before it is used.
    let staged = base.join("_activating").join(backend_key(&backend));
    let _ = fs::remove_dir_all(&staged);
    fs::create_dir_all(staged.parent().unwrap_or(base)).map_err(|e| e.to_string())?;
    fs::rename(&source, &staged).map_err(|e| e.to_string())?;
    if let Err(error) = put_in_place(base, &backend, &staged) {
        fs::rename(&staged, &source)
            .log_failure("restoring the runtime folder after a failed change");
        return Err(error);
    }
    Ok(info)
}

/// Deletes an archived version (never the active one).
pub fn delete_runtime_version(
    backend: RuntimeBackendKind,
    version: &str,
    spanish: bool,
) -> Result<(), String> {
    if !valid_version_name(version) {
        return Err("Invalid runtime version.".into());
    }
    let dir = archive_dir(&runtimes_base_dir(), &resolve_backend(backend)).join(version);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| {
            if spanish {
                format!("Could not delete that version: {e}")
            } else {
                format!("Could not remove that version: {e}")
            }
        })?;
    }
    Ok(())
}

pub(super) fn release_client(spanish: bool) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        // A server that stops answering would leave the installation waiting for ever.
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| {
            if spanish {
                format!("Error creando cliente HTTP: {e}")
            } else {
                format!("Error creating HTTP client: {e}")
            }
        })
}

pub(super) async fn fetch_releases(
    client: &reqwest::Client,
    spanish: bool,
) -> Result<Vec<GithubRelease>, String> {
    client
        .get(GITHUB_RELEASES_URL)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| {
            if spanish {
                format!("Error consultando GitHub Releases: {e}")
            } else {
                format!("Error fetching GitHub releases: {e}")
            }
        })?
        .error_for_status()
        .map_err(|e| format!("GitHub returned an HTTP error: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Could not parse the llama.cpp release list: {e}"))
}

pub(super) fn compatible_release<'a>(
    releases: &'a [GithubRelease],
    backend: &RuntimeBackendKind,
) -> Option<(&'a GithubRelease, Vec<GithubAsset>)> {
    releases
        .iter()
        .filter(|release| !release.draft)
        .find_map(|release| {
            select_release_assets(&release.assets, backend).map(|assets| (release, assets))
        })
}

pub(super) fn build_number(tag: &str) -> Option<u64> {
    tag.strip_prefix('b')?.parse().ok()
}
