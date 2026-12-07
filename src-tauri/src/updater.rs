use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub repo: String,
    pub release_url: String,
    pub release_notes: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UpdaterConfig {
    repo: String,
}

fn updater_config_path() -> PathBuf {
    crate::loors_data_dir().join("updater.json")
}

fn load_saved_repo() -> Option<String> {
    let raw = fs::read_to_string(updater_config_path()).ok()?;
    let cfg: UpdaterConfig = serde_json::from_str(&raw).ok()?;
    let trimmed = cfg.repo.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn save_update_repo(repo: &str) -> Result<(), String> {
    let path = updater_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create configuration directory: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&UpdaterConfig {
        repo: repo.trim().to_string(),
    })
    .map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| format!("Could not save updater.json: {e}"))
}

pub fn configured_update_repo() -> Option<String> {
    if let Some(saved) = load_saved_repo() {
        return Some(saved);
    }
    if let Ok(v) = std::env::var("LOORS_UPDATE_REPO") {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    if let Some(v) = option_env!("LOORS_UPDATE_REPO") {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    if let Some(v) = option_env!("GITHUB_REPOSITORY") {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    Some("IonAlfaro/loors".to_string())
}

pub fn current_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn parse_semver(raw: &str) -> Result<semver::Version, String> {
    semver::Version::parse(raw.trim().trim_start_matches(['v', 'V']))
        .map_err(|_| format!("Invalid update version: {raw}"))
}

fn is_newer_version(current: &str, latest: &str) -> Result<bool, String> {
    Ok(parse_semver(latest)?
        .cmp_precedence(&parse_semver(current)?)
        .is_gt())
}

fn select_platform_asset(assets: &[Value]) -> Option<(String, String, Option<u64>)> {
    select_asset(
        assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var_os("APPIMAGE").is_some_and(|path| !path.is_empty()),
    )
}

fn select_asset(
    assets: &[Value],
    os: &str,
    arch: &str,
    running_appimage: bool,
) -> Option<(String, String, Option<u64>)> {
    let items: Vec<(String, String, Option<u64>)> = assets
        .iter()
        .filter_map(|a| {
            let name = a.get("name")?.as_str()?.to_string();
            let url = a.get("browser_download_url")?.as_str()?.to_string();
            let size = a.get("size").and_then(|s| s.as_u64());
            Some((name, url, size))
        })
        .collect();

    if os == "windows" {
        items
            .iter()
            .find(|(n, _, _)| n.to_ascii_lowercase().ends_with("-setup.exe"))
            .or_else(|| {
                items
                    .iter()
                    .find(|(n, _, _)| n.to_ascii_lowercase().ends_with(".exe"))
            })
            .or_else(|| {
                items
                    .iter()
                    .find(|(n, _, _)| n.to_ascii_lowercase().ends_with(".msi"))
            })
            .cloned()
    } else {
        let extension = match (os, running_appimage) {
            ("macos", _) => ".dmg",
            ("linux", true) => ".appimage",
            ("linux", false) => ".deb",
            _ => return None,
        };
        let arch_aliases: &[&str] = match arch {
            "x86_64" => &["x64", "amd64"],
            "aarch64" => &["aarch64", "arm64"],
            "x86" => &["x86", "i386", "i686"],
            "arm" => &["arm", "armhf", "armv7"],
            _ => &[],
        };
        items.into_iter().find(|(name, _, _)| {
            let name = name.to_ascii_lowercase().replace("x86_64", "x64");
            name.strip_suffix(extension).is_some_and(|stem| {
                stem.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|label| {
                        label == arch
                            || arch_aliases.contains(&label)
                            || (os == "macos" && matches!(label, "universal" | "universal2"))
                    })
            })
        })
    }
}

pub async fn check_for_updates(repo_override: Option<String>) -> Result<UpdateCheckResult, String> {
    let repo = repo_override
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .or_else(configured_update_repo)
        .ok_or_else(|| {
            "Update repository not configured yet (e.g. your-user/loors).".to_string()
        })?;

    let valid_segment = |segment: &str| {
        !segment.is_empty()
            && !matches!(segment, "." | "..")
            && segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    };
    if !repo
        .split_once('/')
        .is_some_and(|(owner, name)| valid_segment(owner) && valid_segment(name))
    {
        return Err(
            "Invalid repository format. Use 'user/repository' (e.g. your-user/loors).".to_string(),
        );
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("Loors-Desktop/{}", current_app_version()))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not query GitHub Releases: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Err(format!(
            "No release has been published yet at github.com/{repo}."
        ));
    }
    if !resp.status().is_success() {
        return Err(format!(
            "Error HTTP {} consultando actualizaciones en {repo}.",
            resp.status()
        ));
    }

    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid JSON response from GitHub: {e}"))?;

    let tag = payload
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "GitHub did not return the release version.".to_string())?;
    let release_url = payload
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases"));
    let release_notes = payload
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let assets = payload
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let selected = select_platform_asset(assets);

    let current = current_app_version();
    let latest_clean = parse_semver(tag)?.to_string();
    let update_available = is_newer_version(&current, &latest_clean)?;

    Ok(UpdateCheckResult {
        current_version: current,
        latest_version: latest_clean,
        update_available,
        repo,
        release_url,
        release_notes,
        asset_name: selected.as_ref().map(|(n, _, _)| n.clone()),
        asset_url: selected.as_ref().map(|(_, u, _)| u.clone()),
        asset_size: selected.and_then(|(_, _, s)| s),
    })
}

pub struct DownloadedInstaller {
    pub directory: tempfile::TempDir,
    pub path: PathBuf,
}

pub async fn download_update_installer<F>(
    release: &UpdateCheckResult,
    mut on_progress: F,
) -> Result<DownloadedInstaller, String>
where
    F: FnMut(UpdateProgressEvent),
{
    let (asset_url, asset_name) = release
        .asset_url
        .as_deref()
        .zip(release.asset_name.as_deref())
        .ok_or_else(|| "No installer is available for this system.".to_string())?;
    let TrustedAsset {
        expected_sha256,
        expected_size,
        signature_url,
    } = verify_release_metadata(release, asset_url, asset_name).await?;

    let safe_name = safe_installer_name(asset_name)?;

    let directory = tempfile::Builder::new()
        .prefix("loors-update-")
        .tempdir()
        .map_err(|e| format!("Could not create the temporary folder: {e}"))?;
    let dest = directory.path().join(&safe_name);

    on_progress(UpdateProgressEvent {
        stage: "connecting".to_string(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: Some(0),
        message: format!("Downloading {safe_name}…"),
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .user_agent(format!("Loors-Desktop/{}", current_app_version()))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let resp = client
        .get(asset_url)
        .send()
        .await
        .map_err(|e| format!("Error downloading update: {e}"))?
        .error_for_status()
        .map_err(|e| format!("HTTP error downloading update: {e}"))?;

    let total_bytes = Some(expected_size);
    let mut file = fs::File::create_new(&dest)
        .map_err(|e| format!("Could not create {}: {e}", dest.display()))?;
    let downloaded =
        stream_to_file(resp, &mut file, &safe_name, expected_size, &mut on_progress).await?;

    let actual_sha256 =
        compute_sha256(&dest).map_err(|e| format!("Error calculating installer SHA-256: {e}"))?;
    if actual_sha256 != expected_sha256 {
        return Err("Installer SHA-256 verification failed".into());
    }
    if let (Some(url), Some(public_key)) = (signature_url, update_public_key()?) {
        let signature = client
            .get(&url)
            .send()
            .await
            .and_then(|response| response.error_for_status())
            .map_err(|e| format!("Error downloading update signature: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("Error downloading update signature: {e}"))?;
        let installer = fs::read(&dest).map_err(|e| format!("Error reading installer: {e}"))?;
        verify_update_signature(&public_key, &installer, &signature)?;
    }

    file.sync_all()
        .map_err(|e| format!("Could not save the installer: {e}"))?;
    drop(file);

    on_progress(UpdateProgressEvent {
        stage: "installing".to_string(),
        downloaded_bytes: downloaded,
        total_bytes,
        percent: Some(100),
        message: "Starting the installer…".to_string(),
    });

    Ok(DownloadedInstaller {
        directory,
        path: dest,
    })
}

/// What the trusted release metadata says about the installer being downloaded.
struct TrustedAsset {
    expected_sha256: String,
    expected_size: u64,
    signature_url: Option<String>,
}

/// Re-fetches the release from the trusted repository and checks it matches what the caller
/// was shown, so the download never relies on caller-supplied URLs or hashes.
async fn verify_release_metadata(
    release: &UpdateCheckResult,
    asset_url: &str,
    asset_name: &str,
) -> Result<TrustedAsset, String> {
    // Re-fetch trusted release metadata rather than trusting caller-supplied URLs or hashes.
    let trusted_repo = option_env!("LOORS_UPDATE_REPO").unwrap_or("IonAlfaro/loors");
    if !release.repo.eq_ignore_ascii_case(trusted_repo) {
        return Err("Untrusted update repository".into());
    }
    let fresh = check_for_updates(Some(trusted_repo.to_string())).await?;
    if !fresh.update_available
        || fresh.latest_version != release.latest_version
        || fresh.asset_url.as_deref() != Some(asset_url)
        || fresh.asset_name.as_deref() != Some(asset_name)
    {
        return Err("Update metadata changed or is invalid".into());
    }
    let metadata = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Loors-Updater")
        .build()
        .map_err(|e| e.to_string())?
        .get(format!(
            "https://api.github.com/repos/{trusted_repo}/releases/latest"
        ))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json::<Value>()
        .await
        .map_err(|e| e.to_string())?;
    let tag = metadata
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("Missing release tag")?;
    if parse_semver(tag)?.to_string() != fresh.latest_version {
        return Err("Release changed during verification".into());
    }
    let asset = metadata
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| {
            assets.iter().find(|a| {
                a.get("name").and_then(Value::as_str) == Some(asset_name)
                    && a.get("browser_download_url").and_then(Value::as_str) == Some(asset_url)
            })
        })
        .ok_or("Missing trusted release asset")?;
    let expected_sha256 = asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Release asset has no valid SHA-256 digest")?
        .to_ascii_lowercase();
    let expected_size = asset
        .get("size")
        .and_then(Value::as_u64)
        .filter(|s| *s > 0 && *s <= 2 * 1024 * 1024 * 1024)
        .ok_or("Invalid installer size")?;
    if !asset_url.starts_with(&format!(
        "https://github.com/{trusted_repo}/releases/download/"
    )) {
        return Err("Untrusted installer URL".into());
    }
    let signature_url = match update_public_key()? {
        None => None,
        Some(_) => {
            let signature_name = format!("{asset_name}.sig");
            let url = metadata
                .get("assets")
                .and_then(Value::as_array)
                .and_then(|assets| {
                    assets.iter().find(|a| {
                        a.get("name").and_then(Value::as_str) == Some(signature_name.as_str())
                    })
                })
                .and_then(|a| a.get("browser_download_url").and_then(Value::as_str))
                .ok_or("This release has no update signature; refusing to install it")?;
            if !url.starts_with(&format!(
                "https://github.com/{trusted_repo}/releases/download/"
            )) {
                return Err("Untrusted update signature URL".into());
            }
            Some(url.to_owned())
        }
    };
    Ok(TrustedAsset {
        expected_sha256,
        expected_size,
        signature_url,
    })
}

/// The installer's file name with anything but letters, digits and `.-_` replaced.
fn safe_installer_name(asset_name: &str) -> Result<String, String> {
    let safe_name: String = asset_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe_name.is_empty() || matches!(safe_name.as_str(), "." | "..") {
        return Err("Invalid installer name.".to_string());
    }
    Ok(safe_name)
}

/// Writes the response body to `file`, reporting progress, and returns the bytes written.
async fn stream_to_file<F>(
    resp: reqwest::Response,
    file: &mut fs::File,
    safe_name: &str,
    expected_size: u64,
    on_progress: &mut F,
) -> Result<u64, String>
where
    F: FnMut(UpdateProgressEvent),
{
    let total_bytes = Some(expected_size);
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_reported_bytes = 0;
    let mut last_pct = Some(0);

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Could not read the download: {e}"))?;
        if downloaded.saturating_add(chunk.len() as u64) > expected_size {
            return Err("Installer exceeds trusted size".into());
        }
        file.write_all(&chunk)
            .map_err(|e| format!("Could not write the installer: {e}"))?;
        downloaded += chunk.len() as u64;
        let pct = total_bytes
            .filter(|&t| t > 0)
            .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u8);
        if pct != last_pct || (pct.is_none() && downloaded - last_reported_bytes >= 1024 * 1024) {
            last_pct = pct;
            last_reported_bytes = downloaded;
            on_progress(UpdateProgressEvent {
                stage: "downloading".to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                percent: pct,
                message: match pct {
                    Some(p) => format!("Downloading {safe_name} ({p}%)…"),
                    None => format!(
                        "Downloading {safe_name} ({:.1} MB)…",
                        downloaded as f64 / (1024.0 * 1024.0)
                    ),
                },
            });
        }
    }

    if downloaded == 0 || total_bytes.is_some_and(|size| size != downloaded) {
        return Err("The downloaded installer size does not match the expected size.".into());
    }
    Ok(downloaded)
}

/// Ed25519 public key (base64, 32 raw bytes) of the release signing key,
/// embedded at build time. When present, every installer must carry a valid
/// detached signature: the GitHub digest only proves the download is intact,
/// not that the release was produced by the project's signing key.
fn update_public_key() -> Result<Option<[u8; 32]>, String> {
    let Some(encoded) = option_env!("LOORS_UPDATE_PUBKEY")
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return Ok(None);
    };
    decode_public_key(encoded).map(Some)
}

fn decode_public_key(encoded: &str) -> Result<[u8; 32], String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| "Invalid embedded update public key".to_string())
}

/// Accept a raw 64-byte signature or its base64 text form.
fn verify_update_signature(
    public_key: &[u8; 32],
    installer: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    use base64::Engine as _;
    let raw = if signature.len() == 64 {
        signature.to_vec()
    } else {
        let text = std::str::from_utf8(signature).map_err(|_| "Invalid update signature")?;
        base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .map_err(|_| "Invalid update signature")?
    };
    if raw.len() != 64 {
        return Err("Invalid update signature".into());
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key)
        .verify(installer, &raw)
        .map_err(|_| "Update signature verification failed; the installer was not produced by the Loors release key".into())
}

pub fn launch_installer(installer_path: &Path) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let executable = std::env::current_exe()
            .map_err(|e| format!("Could not locate Loors to restart it: {e}"))?;
        let ps_script = r#"
            $ErrorActionPreference = 'Stop'
            $installer = $env:LOORS_UPDATE_INSTALLER
            try {
                $appProcess = Get-Process -Id ([int]$env:LOORS_UPDATE_PID) -ErrorAction SilentlyContinue
                if ($appProcess) { $appProcess | Wait-Process -Timeout 60 }
                if ([IO.Path]::GetExtension($installer) -ieq '.msi') {
                    $quotedInstaller = '"' + $installer + '"'
                    $process = Start-Process 'msiexec.exe' -ArgumentList '/i',$quotedInstaller,'/qn','/norestart' -PassThru -Wait -WindowStyle Hidden
                } else {
                    $process = Start-Process -FilePath $installer -ArgumentList '/S' -PassThru -Wait -WindowStyle Hidden
                }
                if ($process.ExitCode -ne 0) { throw "Installer exit code: $($process.ExitCode)" }
            } catch {
                Add-Type -AssemblyName PresentationFramework
                [void][System.Windows.MessageBox]::Show($_.Exception.Message, 'Loors Update')
            } finally {
                Remove-Item -LiteralPath $installer -ErrorAction SilentlyContinue
                Remove-Item -LiteralPath ([IO.Path]::GetDirectoryName($installer)) -ErrorAction SilentlyContinue
                if (-not (Get-Process -Id ([int]$env:LOORS_UPDATE_PID) -ErrorAction SilentlyContinue) -and
                    (Test-Path -LiteralPath $env:LOORS_UPDATE_EXECUTABLE)) {
                    Start-Process -FilePath $env:LOORS_UPDATE_EXECUTABLE
                }
            }
        "#;

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("LOORS_UPDATE_PID", std::process::id().to_string())
            .env("LOORS_UPDATE_INSTALLER", installer_path)
            .env("LOORS_UPDATE_EXECUTABLE", executable)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not launch the silent updater: {e}"))?;
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("open")
            .arg(installer_path)
            .status()
            .map_err(|e| format!("Could not open the DMG: {e}"))?;
        if !status.success() {
            return Err(format!("Could not open the DMG: {status}"));
        }
        Ok(false)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_appimage = installer_path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"));
        if is_appimage {
            fs::set_permissions(installer_path, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("Could not prepare the AppImage: {e}"))?;
        }
        if let Some(current_appimage) = std::env::var_os("APPIMAGE").filter(|path| !path.is_empty())
        {
            let current_path = PathBuf::from(&current_appimage);
            if let Some(parent) = current_path.parent().filter(|_| is_appimage) {
                let replace = || -> std::io::Result<()> {
                    let staged = tempfile::NamedTempFile::new_in(parent)?;
                    fs::copy(installer_path, staged.path())?;
                    staged.as_file().sync_all()?;
                    staged.persist(&current_path)?;
                    Ok(())
                };
                if replace().is_ok()
                    && std::process::Command::new(&current_path)
                        .env_remove("APPIMAGE")
                        .env_remove("APPDIR")
                        .env_remove("ARGV0")
                        .env_remove("OWD")
                        .spawn()
                        .is_ok()
                {
                    return Ok(true);
                }
            }
        }
        if let Some(parent) = installer_path.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Could not open the installer folder: {e}"))?;
        }
        Ok(false)
    }
}

/// Computes the SHA-256 hash of a file.
pub fn compute_sha256(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("Could not open the file for SHA-256: {e}"))?;

    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 8192];

    loop {
        let bytes_read = file
            .read(&mut buffer)
            .map_err(|e| format!("Error reading the file for SHA-256: {e}"))?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }

    let result = hasher.finalize();
    Ok(hex::encode(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_signatures_must_match_the_release_key_and_installer() {
        use base64::Engine as _;
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public_key: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let installer = b"installer bytes";
        let signature = pair.sign(installer);
        // Raw signature, as produced by `openssl pkeyutl -sign -rawin`.
        assert!(verify_update_signature(&public_key, installer, signature.as_ref()).is_ok());
        let text = base64::engine::general_purpose::STANDARD.encode(signature.as_ref());
        assert!(verify_update_signature(&public_key, installer, text.as_bytes()).is_ok());
        assert!(
            verify_update_signature(&public_key, b"tampered installer", signature.as_ref())
                .is_err()
        );
        let other =
            Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref())
                .unwrap();
        let other_key: [u8; 32] = other.public_key().as_ref().try_into().unwrap();
        assert!(verify_update_signature(&other_key, installer, signature.as_ref()).is_err());
        assert!(verify_update_signature(&public_key, installer, b"short").is_err());
        let encoded = base64::engine::general_purpose::STANDARD.encode(public_key);
        assert_eq!(decode_public_key(&encoded).unwrap(), public_key);
        assert!(decode_public_key("not-a-key").is_err());
    }

    #[test]
    fn selects_unix_installers_by_format_and_architecture() {
        let assets = [
            "Loors_1.2.3_aarch64.dmg",
            "Loors_1.2.3_x64.dmg",
            "Loors_1.2.3_aarch64.AppImage",
            "Loors_1.2.3_amd64.AppImage",
            "Loors_1.2.3_amd64.deb",
            "Loors_1.2.3_universal.dmg",
        ].map(|name| serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/owner/repo/releases/download/v1.2.3/{name}"),
        }));
        let selected = |assets: &[Value], os, arch, appimage| {
            select_asset(assets, os, arch, appimage).map(|(name, _, _)| name)
        };

        assert_eq!(
            selected(&assets, "macos", "x86_64", false).as_deref(),
            Some("Loors_1.2.3_x64.dmg")
        );
        assert_eq!(
            selected(&assets[5..], "macos", "x86_64", false).as_deref(),
            Some("Loors_1.2.3_universal.dmg")
        );
        assert!(selected(&assets[..1], "macos", "x86_64", false).is_none());
        assert_eq!(
            selected(&assets, "linux", "x86_64", true).as_deref(),
            Some("Loors_1.2.3_amd64.AppImage")
        );
        assert_eq!(
            selected(&assets, "linux", "x86_64", false).as_deref(),
            Some("Loors_1.2.3_amd64.deb")
        );
        assert!(selected(&assets, "linux", "aarch64", false).is_none());
        assert!(selected(&assets[4..], "linux", "x86_64", true).is_none());
    }

    #[test]
    fn compares_semver_versions_correctly() {
        assert_eq!(is_newer_version("0.1.0", "0.2.0"), Ok(true));
        assert_eq!(is_newer_version("0.1.0", "v0.1.1"), Ok(true));
        assert_eq!(is_newer_version("0.9.9", "1.0.0"), Ok(true));
        assert_eq!(is_newer_version("0.2.0", "0.2.0"), Ok(false));
        assert_eq!(is_newer_version("0.2.1", "0.2.0"), Ok(false));
        assert_eq!(is_newer_version("1.0.0", "v0.9.5"), Ok(false));
        assert_eq!(is_newer_version("1.0.0-rc.1", "1.0.0"), Ok(true));
        assert_eq!(is_newer_version("1.0.0", "1.0.0-rc.2"), Ok(false));
        assert_eq!(is_newer_version("1.0.0", "1.0.0+build"), Ok(false));
        assert!(is_newer_version("1.0.0", "invalid").is_err());
    }

    #[test]
    fn installer_names_are_sanitised_and_never_traverse() {
        assert_eq!(
            safe_installer_name("Loors_0.1.0_x64-setup.exe").unwrap(),
            "Loors_0.1.0_x64-setup.exe"
        );
        assert_eq!(
            safe_installer_name("../../evil name.exe").unwrap(),
            ".._.._evil_name.exe"
        );
        assert!(!safe_installer_name(r"a/b\c").unwrap().contains(['/', '\\']));
        assert!(safe_installer_name("").is_err());
        assert!(safe_installer_name(".").is_err());
        assert!(safe_installer_name("..").is_err());
    }

    #[test]
    fn public_keys_must_be_exactly_32_base64_bytes() {
        use base64::Engine as _;
        let engine = base64::engine::general_purpose::STANDARD;
        let key = engine.encode([7u8; 32]);
        assert_eq!(
            decode_public_key(&format!(
                "  {key}
"
            ))
            .unwrap(),
            [7u8; 32]
        );
        assert!(decode_public_key(&engine.encode([7u8; 31])).is_err());
        assert!(decode_public_key(&engine.encode([7u8; 33])).is_err());
        assert!(decode_public_key("not base64!").is_err());
        assert!(decode_public_key("").is_err());
    }

    #[test]
    fn sha256_of_a_file_matches_the_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("installer.bin");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            compute_sha256(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::write(&file, []).unwrap();
        assert_eq!(
            compute_sha256(&file).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(compute_sha256(&dir.path().join("missing")).is_err());
    }
}
