use crate::hardware::{detect_hardware_profile, RuntimeBackendKind};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GITHUB_RELEASES_URL: &str =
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
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CustomRuntimeConfig {
    binary_path: String,
}

fn custom_runtime_config_path() -> PathBuf {
    crate::loors_data_dir().join("runtime_custom.json")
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
    if !trimmed.is_empty() && !Path::new(trimmed).exists() {
        return Err(if spanish {
            format!("El binario especificado no existe: {trimmed}")
        } else {
            format!("The specified binary does not exist: {trimmed}")
        });
    }
    let cfg_path = custom_runtime_config_path();
    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            if spanish {
                format!("Could not create the configuration folder: {e}")
            } else {
                format!("Could not create configuration directory: {e}")
            }
        })?;
    }
    let json = serde_json::to_string_pretty(&CustomRuntimeConfig {
        binary_path: trimmed.to_string(),
    })
    .map_err(|e| e.to_string())?;
    fs::write(cfg_path, json).map_err(|e| {
        if spanish {
            format!("Could not save the custom runtime: {e}")
        } else {
            format!("Could not save custom runtime: {e}")
        }
    })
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
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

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

    RuntimeStatusSnapshot {
        install_dir: base.to_string_lossy().to_string(),
        installed,
        custom_binary_path: load_custom_runtime_path(),
    }
}

pub fn find_installed_binary(requested: RuntimeBackendKind) -> Option<RuntimeInstallInfo> {
    if let Some(custom_path) = load_custom_runtime_path() {
        if Path::new(&custom_path).exists() {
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
const KEPT_VERSIONS: usize = 2;

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeVersion {
    pub backend: RuntimeBackendKind,
    pub version: String,
    pub binary_path: String,
    /// The version `llama-server` is started from.
    pub active: bool,
}

fn archive_dir(base: &Path, backend: &RuntimeBackendKind) -> PathBuf {
    base.join("_archive").join(backend_key(backend))
}

fn valid_version_name(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn read_manifest(dir: &Path) -> Option<RuntimeInstallInfo> {
    serde_json::from_str(&fs::read_to_string(dir.join("manifest.json")).ok()?).ok()
}

/// Moves the installed version of `backend` into the archive (or deletes it when it has no
/// readable version), then keeps only the newest `KEPT_VERSIONS` archived ones.
fn archive_installed(base: &Path, backend: &RuntimeBackendKind) -> Result<(), String> {
    let active = base.join(backend_key(backend));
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
    kept.sort_by_key(|item| std::cmp::Reverse(item.0));
    for (_, path) in kept.into_iter().skip(KEPT_VERSIONS) {
        let _ = fs::remove_dir_all(path);
    }
    Ok(())
}

/// An archived copy of the version that is active is a leftover (reinstalling the same release
/// archives it first): it would be offered as "another version" to switch to.
fn drop_archived_copy_of_active(base: &Path, backend: &RuntimeBackendKind) {
    let Some(active) = read_manifest(&base.join(backend_key(backend))) else {
        return;
    };
    if valid_version_name(&active.version) {
        let _ = fs::remove_dir_all(archive_dir(base, backend).join(&active.version));
    }
}

/// Every installed version: the active one of each backend and the archived ones.
pub fn list_runtime_versions() -> Vec<RuntimeVersion> {
    for kind in [
        RuntimeBackendKind::Cuda,
        RuntimeBackendKind::Vulkan,
        RuntimeBackendKind::Rocm,
        RuntimeBackendKind::Metal,
        RuntimeBackendKind::Cpu,
    ] {
        drop_archived_copy_of_active(&runtimes_base_dir(), &kind);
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
        let mut archived: Vec<RuntimeVersion> =
            fs::read_dir(archive_dir(&runtimes_base_dir(), &kind))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let info = read_manifest(&entry.path())?;
                    let name = entry.file_name().to_string_lossy().to_string();
                    (info.version == name && Path::new(&info.binary_path).exists()).then(|| {
                        RuntimeVersion {
                            backend: kind.clone(),
                            version: name,
                            binary_path: info.binary_path,
                            active: false,
                        }
                    })
                })
                .collect();
        archived.sort_by_key(|item| std::cmp::Reverse(build_number(&item.version)));
        versions.extend(archived);
    }
    versions
}

/// Makes an archived version the active one; the current one takes its place in the archive.
pub fn activate_runtime_version(
    backend: RuntimeBackendKind,
    version: &str,
    spanish: bool,
) -> Result<RuntimeInstallInfo, String> {
    activate_in(&runtimes_base_dir(), backend, version, spanish)
}

fn activate_in(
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
    if read_manifest(&source).is_none() {
        return Err(message(
            "That version is no longer saved.",
            "That version is no longer stored.",
        ));
    }
    // Take the chosen version out of the archive first: setting the current one aside prunes the
    // archive to its newest entries, and an older version would be deleted before it is used.
    let staged = base.join("_activating").join(backend_key(&backend));
    let _ = fs::remove_dir_all(&staged);
    fs::create_dir_all(staged.parent().unwrap_or(base)).map_err(|e| e.to_string())?;
    fs::rename(&source, &staged).map_err(|e| e.to_string())?;
    let archived = archive_installed(base, &backend);
    if let Err(e) = archived {
        let _ = fs::rename(&staged, &source);
        return Err(format!(
            "{}: {e}",
            message(
                "Could not set the current runtime aside (is another process using it?)",
                "Could not set the current runtime aside (is another process using it?)"
            )
        ));
    }
    let active = base.join(backend_key(&backend));
    fs::rename(&staged, &active).map_err(|e| {
        format!(
            "{}: {e}",
            message(
                "Could not activate that version",
                "Could not activate that version"
            )
        )
    })?;
    let binary_name = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let binary_path = find_file_recursive(&active, binary_name).ok_or_else(|| {
        message(
            "The saved version does not contain llama-server.",
            "The stored version has no llama-server.",
        )
    })?;
    let mut info = read_manifest(&active)
        .ok_or_else(|| message("Manifest ilegible.", "Unreadable manifest."))?;
    info.binary_path = binary_path.to_string_lossy().to_string();
    let raw = serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?;
    fs::write(active.join("manifest.json"), raw).map_err(|e| e.to_string())?;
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

fn release_client(spanish: bool) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .build()
        .map_err(|e| {
            if spanish {
                format!("Error creando cliente HTTP: {e}")
            } else {
                format!("Error creating HTTP client: {e}")
            }
        })
}

async fn fetch_releases(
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

fn compatible_release<'a>(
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

fn build_number(tag: &str) -> Option<u64> {
    tag.strip_prefix('b')?.parse().ok()
}

pub async fn check_runtime_updates(spanish: bool) -> Result<BTreeMap<String, String>, String> {
    let installed = get_runtime_status().installed;
    if installed.is_empty() {
        return Ok(BTreeMap::new());
    }

    let releases = fetch_releases(&release_client(spanish)?, spanish).await?;
    Ok(available_runtime_updates(&installed, &releases))
}

fn available_runtime_updates(
    installed: &[RuntimeInstallInfo],
    releases: &[GithubRelease],
) -> BTreeMap<String, String> {
    installed
        .iter()
        .filter_map(|runtime| {
            let installed_build = build_number(&runtime.version)?;
            let (release, _) = compatible_release(releases, &runtime.backend)?;
            (build_number(&release.tag_name)? > installed_build).then(|| {
                (
                    backend_key(&runtime.backend).to_owned(),
                    release.tag_name.clone(),
                )
            })
        })
        .collect()
}

pub async fn install_runtime<F>(
    requested: RuntimeBackendKind,
    spanish: bool,
    on_progress: F,
) -> Result<RuntimeInstallInfo, String>
where
    F: Fn(RuntimeDownloadEvent) + Send + Sync,
{
    let backend = resolve_backend(requested);
    on_progress(RuntimeDownloadEvent {
        backend: backend.clone(),
        stage: "fetching_release".into(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: None,
        message: if spanish {
            format!(
                "Looking for the latest official llama.cpp release for {}...",
                backend_key(&backend)
            )
        } else {
            format!(
                "Checking the latest official llama.cpp release for {}...",
                backend_key(&backend)
            )
        },
    });

    let client = release_client(spanish)?;
    let releases = fetch_releases(&client, spanish).await?;
    let (release, assets_to_download) =
        compatible_release(&releases, &backend).ok_or_else(|| {
            if spanish {
                format!(
                    "No compatible package found in the last 10 llama.cpp releases for {} ({}-{}).",
                    backend_key(&backend),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            } else {
                format!(
            "No compatible package was found in the last 10 llama.cpp releases for {} ({}-{}).",
            backend_key(&backend),
            std::env::consts::OS,
            std::env::consts::ARCH
        )
            }
        })?;

    let target_dir = runtimes_base_dir().join(backend_key(&backend));
    // The version being replaced is kept so a worse update can be rolled back.
    // Failing here (a file still in use) would leave old and new files mixed.
    archive_installed(&runtimes_base_dir(), &backend).map_err(|e| {
        format!("Could not replace the installed runtime (is another process using it?): {e}")
    })?;
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create the runtime directory: {e}"))?;

    let primary_name = assets_to_download[0].name.clone();

    for asset in &assets_to_download {
        let archive_path = target_dir.join(&asset.name);
        download_asset(
            &client,
            asset,
            &archive_path,
            &backend,
            spanish,
            &on_progress,
        )
        .await?;

        on_progress(RuntimeDownloadEvent {
            backend: backend.clone(),
            stage: "extracting".into(),
            downloaded_bytes: asset.size,
            total_bytes: Some(asset.size),
            percent: Some(100.0),
            message: if spanish {
                format!("Extrayendo {}...", asset.name)
            } else {
                format!("Extracting {}...", asset.name)
            },
        });

        extract_archive(&archive_path, &target_dir, spanish)?;
        let _ = fs::remove_file(&archive_path);
    }

    let binary_name = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };

    let binary_path = find_file_recursive(&target_dir, binary_name).ok_or_else(|| {
        if spanish { format!("Se extrajo el paquete pero no se encontró '{binary_name}' dentro de {target_dir:?}.") } else { format!("The package was extracted, but '{binary_name}' was not found inside {target_dir:?}.") }
    })?;

    #[cfg(unix)]
    ensure_executable(&binary_path, spanish)?;

    let info = RuntimeInstallInfo {
        backend: backend.clone(),
        version: release.tag_name.clone(),
        binary_path: binary_path.to_string_lossy().to_string(),
        asset_name: primary_name,
    };

    let manifest_raw = serde_json::to_string_pretty(&info).map_err(|e| {
        if spanish {
            format!("Error serializando manifest: {e}")
        } else {
            format!("Error serializing manifest: {e}")
        }
    })?;
    fs::write(target_dir.join("manifest.json"), manifest_raw).map_err(|e| {
        if spanish {
            format!("Error guardando manifest.json: {e}")
        } else {
            format!("Error saving manifest.json: {e}")
        }
    })?;
    drop_archived_copy_of_active(&runtimes_base_dir(), &backend);

    on_progress(RuntimeDownloadEvent {
        backend,
        stage: "done".into(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: Some(100.0),
        message: if spanish {
            format!("llama.cpp {} instalado correctamente.", info.version)
        } else {
            format!("llama.cpp {} installed successfully.", info.version)
        },
    });

    Ok(info)
}

fn is_supported_archive(name: &str) -> bool {
    name.ends_with(".zip") || name.ends_with(".tar.gz") || name.ends_with(".tgz")
}

fn select_release_assets(
    assets: &[GithubAsset],
    backend: &RuntimeBackendKind,
) -> Option<Vec<GithubAsset>> {
    select_release_assets_for(
        assets,
        backend,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn select_release_assets_for(
    assets: &[GithubAsset],
    backend: &RuntimeBackendKind,
    os: &str,
    arch: &str,
) -> Option<Vec<GithubAsset>> {
    let find_archive = |predicates: &[&str], excludes: &[&str]| -> Option<GithubAsset> {
        assets
            .iter()
            .find(|a| {
                let n = a.name.to_lowercase();
                is_supported_archive(&n)
                    && predicates.iter().all(|p| n.contains(p))
                    && excludes.iter().all(|ex| !n.contains(ex))
            })
            .cloned()
    };

    if os == "windows" {
        match backend {
            RuntimeBackendKind::Cuda => {
                // Match llama-bXXXX-bin-win-cuda-12.4-x64.zip, cuda-13.x, or cuda-cu12.x
                let main = find_archive(&["win", "cuda", "12", "x64"], &["cudart"])
                    .or_else(|| find_archive(&["win", "cuda", "13", "x64"], &["cudart"]))
                    .or_else(|| find_archive(&["win", "cuda", "x64"], &["cudart"]))?;

                let mut list = vec![main.clone()];
                let main_lower = main.name.to_lowercase();
                let cudart = if main_lower.contains("13") {
                    find_archive(&["cudart", "win", "cuda", "13", "x64"], &[])
                        .or_else(|| find_archive(&["cudart", "win", "cuda", "x64"], &[]))
                } else {
                    find_archive(&["cudart", "win", "cuda", "12", "x64"], &[])
                        .or_else(|| find_archive(&["cudart", "win", "cuda", "x64"], &[]))
                };
                if let Some(c) = cudart {
                    if c.name != main.name {
                        list.push(c);
                    }
                }
                Some(list)
            }
            RuntimeBackendKind::Vulkan => {
                find_archive(&["win", "vulkan", "x64"], &[]).map(|a| vec![a])
            }
            // ROCm builds are only selected on Linux.
            RuntimeBackendKind::Rocm => None,
            RuntimeBackendKind::Cpu | RuntimeBackendKind::Auto | RuntimeBackendKind::Metal => {
                find_archive(&["win", "cpu", "x64"], &[])
                    .or_else(|| find_archive(&["win", "avx2", "x64"], &[]))
                    .or_else(|| find_archive(&["win", "noavx", "x64"], &[]))
                    .map(|a| vec![a])
            }
        }
    } else if os == "macos" {
        let arch_hint = if arch == "aarch64" { "arm64" } else { "x64" };
        find_archive(&["macos", arch_hint], &[]).map(|a| vec![a])
    } else {
        let arch_hint = if arch == "aarch64" { "arm64" } else { "x64" };
        match backend {
            RuntimeBackendKind::Vulkan => {
                find_archive(&["ubuntu", "vulkan", arch_hint], &[]).map(|a| vec![a])
            }
            RuntimeBackendKind::Cuda => {
                find_archive(&["ubuntu", "cuda", arch_hint], &["cudart"]).map(|a| vec![a])
            }
            RuntimeBackendKind::Rocm => {
                find_archive(&["ubuntu", "rocm", arch_hint], &[]).map(|a| vec![a])
            }
            _ => find_archive(
                &["ubuntu", arch_hint],
                &[
                    "vulkan", "cuda", "rocm", "sycl", "openvino", "kompute", "hip", "musa",
                ],
            )
            .map(|a| vec![a]),
        }
    }
}

async fn download_asset<F>(
    client: &reqwest::Client,
    asset: &GithubAsset,
    dest: &Path,
    backend: &RuntimeBackendKind,
    spanish: bool,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(RuntimeDownloadEvent),
{
    let resp = client
        .get(&asset.browser_download_url)
        .send()
        .await
        .map_err(|e| {
            if spanish {
                format!("Error descargando {}: {e}", asset.name)
            } else {
                format!("Error downloading {}: {e}", asset.name)
            }
        })?
        .error_for_status()
        .map_err(|e| {
            if spanish {
                format!("Error HTTP descargando {}: {e}", asset.name)
            } else {
                format!("HTTP error downloading {}: {e}", asset.name)
            }
        })?;

    let total = resp.content_length().or(Some(asset.size));
    let mut file =
        File::create(dest).map_err(|e| format!("Could not create {}: {e}", dest.display()))?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_reported: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| {
            if spanish {
                format!("Error leyendo descarga: {e}")
            } else {
                format!("Error reading download: {e}")
            }
        })?;
        file.write_all(&bytes)
            .map_err(|e| format!("Error writing file: {e}"))?;
        downloaded += bytes.len() as u64;

        if downloaded - last_reported >= 512 * 1024 || total == Some(downloaded) {
            last_reported = downloaded;
            let pct = total.map(|t| {
                if t > 0 {
                    (downloaded as f32 / t as f32) * 100.0
                } else {
                    0.0
                }
            });
            on_progress(RuntimeDownloadEvent {
                backend: backend.clone(),
                stage: "downloading".into(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: pct,
                message: if spanish {
                    format!("Descargando {}...", asset.name)
                } else {
                    format!("Downloading {}...", asset.name)
                },
            });
        }
    }

    Ok(())
}

fn extract_archive(archive_path: &Path, dest_dir: &Path, spanish: bool) -> Result<(), String> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz(archive_path, dest_dir, spanish)
    } else {
        extract_zip(archive_path, dest_dir, spanish)
    }
}

fn extract_tar_gz(archive_path: &Path, dest_dir: &Path, spanish: bool) -> Result<(), String> {
    let mut cmd = std::process::Command::new("tar");
    cmd.arg("-xzf").arg(archive_path).arg("-C").arg(dest_dir);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().map_err(|e| {
        if spanish {
            format!("Error ejecutando 'tar' para extraer el paquete: {e}")
        } else {
            format!("Error running 'tar' to extract package: {e}")
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if spanish {
            format!("Error extracting the .tar.gz file: {stderr}")
        } else {
            format!("Error extracting .tar.gz archive: {stderr}")
        });
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_executable(path: &Path, _spanish: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::metadata(path)
        .map_err(|e| format!("Could not read permissions of {}: {e}", path.display()))?;
    let mut perms = meta.permissions();
    let mode = perms.mode();
    if mode & 0o111 == 0 {
        perms.set_mode(mode | 0o755);
        fs::set_permissions(path, perms)
            .map_err(|e| format!("Could not mark {} as executable: {e}", path.display()))?;
    }
    Ok(())
}

fn extract_zip(zip_path: &Path, dest_dir: &Path, spanish: bool) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| {
        if spanish {
            format!("Error abriendo zip: {e}")
        } else {
            format!("Error opening ZIP file: {e}")
        }
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        if spanish {
            format!("Invalid zip file: {e}")
        } else {
            format!("Invalid ZIP file: {e}")
        }
    })?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            if spanish {
                format!("Error leyendo entrada zip: {e}")
            } else {
                format!("Error reading ZIP entry: {e}")
            }
        })?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| {
                if spanish {
                    format!("Error creating folder: {e}")
                } else {
                    format!("Error creating directory: {e}")
                }
            })?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    if spanish {
                        format!("Error creating folder: {e}")
                    } else {
                        format!("Error creating directory: {e}")
                    }
                })?;
            }
            let mut outfile =
                File::create(&out_path).map_err(|e| format!("Error creating file: {e}"))?;
            io::copy(&mut entry, &mut outfile)
                .map_err(|e| format!("Error extracting file: {e}"))?;
        }
    }
    Ok(())
}

fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(target_name))
                .unwrap_or(false)
            {
                return Some(path);
            }
        } else if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, target_name) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> GithubAsset {
        GithubAsset {
            name: name.into(),
            browser_download_url: String::new(),
            size: 0,
        }
    }

    #[test]
    fn reports_only_newer_compatible_builds_for_managed_runtimes() {
        let cpu_archive = if cfg!(target_os = "windows") {
            "llama-bin-win-cpu-x64.zip"
        } else if cfg!(target_os = "macos") {
            if cfg!(target_arch = "aarch64") {
                "llama-bin-macos-arm64.tar.gz"
            } else {
                "llama-bin-macos-x64.tar.gz"
            }
        } else {
            "llama-bin-ubuntu-x64.tar.gz"
        };
        let release = |tag: &str, draft, name: &str| GithubRelease {
            tag_name: tag.into(),
            draft,
            assets: vec![asset(name)],
        };
        let releases = [
            release("b1002", true, cpu_archive),
            release("b1001", false, "source.zip"),
            release("b1000", false, cpu_archive),
        ];
        let runtime = |version: &str| RuntimeInstallInfo {
            backend: RuntimeBackendKind::Cpu,
            version: version.into(),
            binary_path: String::new(),
            asset_name: cpu_archive.into(),
        };
        assert_eq!(
            available_runtime_updates(&[runtime("b999")], &releases),
            BTreeMap::from([("cpu".into(), "b1000".into())]),
        );
        for version in ["b1000", "b1001", "custom"] {
            assert!(available_runtime_updates(&[runtime(version)], &releases).is_empty());
        }
    }

    #[test]
    fn selects_tar_gz_and_zip_assets_across_platforms() {
        let assets = vec![
            asset("llama-b5000-bin-ubuntu-rocm-x64.tar.gz"),
            asset("llama-b5000-bin-ubuntu-sycl-fp32-x64.tar.gz"),
            asset("llama-b5000-bin-ubuntu-openvino-x64.tar.gz"),
            asset("llama-b5000-bin-ubuntu-vulkan-x64.tar.gz"),
            asset("llama-b5000-bin-ubuntu-cuda-12-x64.tar.gz"),
            asset("llama-b5000-bin-ubuntu-x64.tar.gz"),
            asset("llama-b5000-bin-macos-arm64.tar.gz"),
            asset("llama-b5000-bin-win-cpu-x64.zip"),
        ];

        let linux_cpu =
            select_release_assets_for(&assets, &RuntimeBackendKind::Cpu, "linux", "x86_64")
                .unwrap();
        assert_eq!(linux_cpu[0].name, "llama-b5000-bin-ubuntu-x64.tar.gz");

        let linux_vulkan =
            select_release_assets_for(&assets, &RuntimeBackendKind::Vulkan, "linux", "x86_64")
                .unwrap();
        assert_eq!(
            linux_vulkan[0].name,
            "llama-b5000-bin-ubuntu-vulkan-x64.tar.gz"
        );

        let linux_cuda =
            select_release_assets_for(&assets, &RuntimeBackendKind::Cuda, "linux", "x86_64")
                .unwrap();
        assert_eq!(
            linux_cuda[0].name,
            "llama-b5000-bin-ubuntu-cuda-12-x64.tar.gz"
        );

        let linux_rocm =
            select_release_assets_for(&assets, &RuntimeBackendKind::Rocm, "linux", "x86_64")
                .unwrap();
        assert_eq!(linux_rocm[0].name, "llama-b5000-bin-ubuntu-rocm-x64.tar.gz");
        assert!(
            select_release_assets_for(&assets, &RuntimeBackendKind::Rocm, "windows", "x86_64")
                .is_none()
        );

        let macos_metal =
            select_release_assets_for(&assets, &RuntimeBackendKind::Metal, "macos", "aarch64")
                .unwrap();
        assert_eq!(macos_metal[0].name, "llama-b5000-bin-macos-arm64.tar.gz");

        let win_cpu =
            select_release_assets_for(&assets, &RuntimeBackendKind::Cpu, "windows", "x86_64")
                .unwrap();
        assert_eq!(win_cpu[0].name, "llama-b5000-bin-win-cpu-x64.zip");
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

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
        let mut left: Vec<String> =
            fs::read_dir(archive_dir(base.path(), &RuntimeBackendKind::Vulkan))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
        left.sort();
        assert_eq!(left, vec!["b3", "b4"]);
        assert!(activate_in(base.path(), RuntimeBackendKind::Vulkan, "../x", false).is_err());
        assert!(activate_in(base.path(), RuntimeBackendKind::Vulkan, "b1", false).is_err());
    }
}
