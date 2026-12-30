//! Finding, downloading and unpacking a runtime release.

use super::config::{
    archive_dir, archive_installed, backend_key, build_number, compatible_release,
    drop_archived_copy_of_active, fetch_releases, get_runtime_status, read_manifest,
    release_client, resolve_backend, runtimes_base_dir, GithubAsset, GithubRelease,
    RuntimeDownloadEvent, RuntimeInstallInfo, SERVER_BINARY,
};
use crate::hardware::RuntimeBackendKind;
use crate::ignored::LogFailure;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub async fn check_runtime_updates(spanish: bool) -> Result<BTreeMap<String, String>, String> {
    let installed = get_runtime_status().installed;
    if installed.is_empty() {
        return Ok(BTreeMap::new());
    }

    let releases = fetch_releases(&release_client(spanish)?, spanish).await?;
    Ok(available_runtime_updates(&installed, &releases))
}

pub(super) fn available_runtime_updates(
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

/// A release downloaded and unpacked in a folder of its own, ready to take its place.
pub(super) struct PreparedRuntime {
    base: PathBuf,
    /// Removed with this value; empty by then if the installation went well.
    work: tempfile::TempDir,
    info: RuntimeInstallInfo,
}

impl PreparedRuntime {
    pub(super) fn backend(&self) -> &RuntimeBackendKind {
        &self.info.backend
    }

    /// Makes it the active runtime. Nothing may be running on the one it replaces.
    pub(super) fn activate(self) -> Result<RuntimeInstallInfo, String> {
        let backend = &self.info.backend;
        put_in_place(&self.base, backend, &self.work.path().join(UNPACKED))?;
        drop_archived_copy_of_active(&self.base, backend);
        Ok(self.info)
    }
}

/// The folder a release is unpacked in, inside its working folder.
const UNPACKED: &str = "runtime";

/// Downloads the latest official release for a backend, without touching the installed one.
pub(super) async fn prepare_latest_release<F>(
    requested: RuntimeBackendKind,
    spanish: bool,
    on_progress: F,
) -> Result<PreparedRuntime, String>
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

    prepare_release(
        &runtimes_base_dir(),
        &client,
        &release.tag_name,
        &assets_to_download,
        backend,
        spanish,
        &on_progress,
    )
    .await
}

/// Downloads and unpacks a release in a folder of its own, so whatever fails on the way (the
/// network, a full disk) leaves the installed version as it was, and running.
pub(super) async fn prepare_release<F>(
    base: &Path,
    client: &reqwest::Client,
    version: &str,
    assets_to_download: &[GithubAsset],
    backend: RuntimeBackendKind,
    spanish: bool,
    on_progress: &F,
) -> Result<PreparedRuntime, String>
where
    F: Fn(RuntimeDownloadEvent) + Send + Sync,
{
    fs::create_dir_all(base).map_err(|e| format!("Could not create the runtime directory: {e}"))?;
    remove_abandoned_installs(base);
    let work = tempfile::Builder::new()
        .prefix("_installing-")
        .tempdir_in(base)
        .map_err(|e| format!("Could not create the runtime directory: {e}"))?;
    let target_dir = work.path().join(UNPACKED);
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create the runtime directory: {e}"))?;

    let primary_name = assets_to_download[0].name.clone();

    for asset in assets_to_download {
        let archive_path = target_dir.join(&asset.name);
        download_asset(client, asset, &archive_path, &backend, spanish, on_progress).await?;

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

        let destination = target_dir.clone();
        tokio::task::spawn_blocking(move || {
            extract_archive(&archive_path, &destination, spanish)?;
            let _ = fs::remove_file(&archive_path);
            Ok::<_, String>(())
        })
        .await
        .map_err(|e| format!("Runtime extraction failed: {e}"))??;
    }

    let binary_path = find_file_recursive(&target_dir, SERVER_BINARY).ok_or_else(|| {
        if spanish { format!("Se extrajo el paquete pero no se encontró '{SERVER_BINARY}' dentro de {target_dir:?}.") } else { format!("The package was extracted, but '{SERVER_BINARY}' was not found inside {target_dir:?}.") }
    })?;

    #[cfg(unix)]
    ensure_executable(&binary_path, spanish)?;

    let active_dir = base.join(backend_key(&backend));
    let relative = binary_path
        .strip_prefix(&target_dir)
        .map_err(|e| e.to_string())?;
    let info = RuntimeInstallInfo {
        backend: backend.clone(),
        version: version.to_string(),
        binary_path: active_dir.join(relative).to_string_lossy().to_string(),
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
    Ok(PreparedRuntime {
        base: base.to_path_buf(),
        work,
        info,
    })
}

/// Folders of installations that were cut short (the app was closed). One younger than a day may
/// belong to a download still going on.
fn remove_abandoned_installs(base: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let abandoned = entry
            .file_name()
            .to_string_lossy()
            .starts_with("_installing-")
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| {
                    at.elapsed()
                        .is_ok_and(|age| age > std::time::Duration::from_secs(24 * 60 * 60))
                });
        if abandoned {
            fs::remove_dir_all(entry.path()).log_failure("removing an unfinished runtime install");
        }
    }
}

/// Makes the unpacked runtime in `staged` the active one. The version it replaces is kept in the
/// archive so a worse update can be rolled back, and comes back if the new one cannot be moved.
pub(super) fn put_in_place(
    base: &Path,
    backend: &RuntimeBackendKind,
    staged: &Path,
) -> Result<(), String> {
    let active = base.join(backend_key(backend));
    let previous = read_manifest(&active).map(|info| archive_dir(base, backend).join(info.version));
    archive_installed(base, backend).map_err(|e| {
        format!("Could not replace the installed runtime (is another process using it?): {e}")
    })?;
    // On Windows an antivirus may hold the new files for a moment after they are written.
    let mut moved = fs::rename(staged, &active);
    for _ in 0..10 {
        if moved.is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        moved = fs::rename(staged, &active);
    }
    let Err(error) = moved else { return Ok(()) };
    if let Some(previous) = previous.filter(|path| path.is_dir()) {
        fs::rename(previous, &active).log_failure("bringing the previous runtime back");
    }
    Err(format!("Could not put the new runtime in place: {error}"))
}

pub(super) fn is_supported_archive(name: &str) -> bool {
    name.ends_with(".zip") || name.ends_with(".tar.gz") || name.ends_with(".tgz")
}

pub(super) fn select_release_assets(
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

pub(super) fn select_release_assets_for(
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

/// How often a download reports how far it got.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(200);

pub(super) async fn download_asset<F>(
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
    let mut hasher = Sha256::new();
    let mut last_reported = std::time::Instant::now();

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
        hasher.update(&bytes);
        downloaded += bytes.len() as u64;

        if last_reported.elapsed() >= PROGRESS_EVERY || total == Some(downloaded) {
            last_reported = std::time::Instant::now();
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

    if let Some(expected) = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
    {
        if !expected.eq_ignore_ascii_case(&hex::encode(hasher.finalize())) {
            return Err(if spanish {
                format!(
                    "{} llegó dañado: no coincide con el publicado. Inténtalo de nuevo.",
                    asset.name
                )
            } else {
                format!(
                    "{} arrived damaged: it does not match the published file. Try again.",
                    asset.name
                )
            });
        }
    }
    Ok(())
}

pub(super) fn extract_archive(
    archive_path: &Path,
    dest_dir: &Path,
    spanish: bool,
) -> Result<(), String> {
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

pub(super) fn extract_tar_gz(
    archive_path: &Path,
    dest_dir: &Path,
    spanish: bool,
) -> Result<(), String> {
    let mut cmd = crate::host_env::host(std::process::Command::new("tar"));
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
pub(super) fn ensure_executable(path: &Path, _spanish: bool) -> Result<(), String> {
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

pub(super) fn extract_zip(zip_path: &Path, dest_dir: &Path, spanish: bool) -> Result<(), String> {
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

pub(super) fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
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
