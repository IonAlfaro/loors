//! Downloads an update, verifies its signature and launches the installer.

use super::config::UpdateProgressEvent;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
#[cfg(all(unix, not(target_os = "macos")))]
use std::path::PathBuf;

/// The installer's file name with anything but letters, digits and `.-_` replaced.
pub(super) fn safe_installer_name(asset_name: &str) -> Result<String, String> {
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
pub(super) async fn stream_to_file<F>(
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
pub(super) fn update_public_key() -> Result<Option<[u8; 32]>, String> {
    let Some(encoded) = option_env!("LOORS_UPDATE_PUBKEY")
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return Ok(None);
    };
    decode_public_key(encoded).map(Some)
}

pub(super) fn decode_public_key(encoded: &str) -> Result<[u8; 32], String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| "Invalid embedded update public key".to_string())
}

/// Accept a raw 64-byte signature or its base64 text form.
pub(super) fn verify_update_signature(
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

/// What became of a downloaded update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    /// Loors must exit: the installer is waiting for it, or the new version is starting.
    Restarting,
    /// The new version is in place and nothing was started.
    Replaced,
    /// The download was left for the user to install.
    Manual,
}

/// Unpacks `archive` (a `.app.tar.gz`) and puts it where `bundle` is. The old bundle is only
/// removed once the new one is in place.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn replace_app_bundle(archive: &Path, bundle: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let parent = bundle
        .parent()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "the app has no parent folder"))?;
    // Next to the bundle, so the final moves stay on one file system.
    let staging = tempfile::Builder::new()
        .prefix(".loors-update-")
        .tempdir_in(parent)?;
    let status = crate::host_env::host(std::process::Command::new("tar"))
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(staging.path())
        .status()?;
    let unpacked = staging.path().join("Loors.app");
    if !status.success() || !unpacked.join("Contents").is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the download does not contain Loors.app",
        ));
    }
    let previous = staging.path().join("previous.app");
    fs::rename(bundle, &previous)?;
    if let Err(error) = fs::rename(&unpacked, bundle) {
        let _ = fs::rename(&previous, bundle);
        return Err(error);
    }
    Ok(())
}

pub fn launch_installer(installer_path: &Path, relaunch: bool) -> Result<InstallOutcome, String> {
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
                    $env:LOORS_UPDATE_EXECUTABLE -and (Test-Path -LiteralPath $env:LOORS_UPDATE_EXECUTABLE)) {
                    Start-Process -FilePath $env:LOORS_UPDATE_EXECUTABLE
                }
            }
        "#;

        crate::host_env::host(std::process::Command::new("powershell.exe"))
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("LOORS_UPDATE_PID", std::process::id().to_string())
            .env("LOORS_UPDATE_INSTALLER", installer_path)
            .env(
                "LOORS_UPDATE_EXECUTABLE",
                if relaunch {
                    executable.as_os_str()
                } else {
                    std::ffi::OsStr::new("")
                },
            )
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not launch the silent updater: {e}"))?;
        Ok(InstallOutcome::Restarting)
    }

    #[cfg(target_os = "macos")]
    {
        let executable = std::env::current_exe()
            .map_err(|e| format!("Could not locate Loors to replace it: {e}"))?;
        let bundle = executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"));
        if let Some(bundle) = bundle {
            replace_app_bundle(installer_path, bundle)
                .map_err(|e| format!("Could not replace {}: {e}", bundle.display()))?;
            if !relaunch {
                return Ok(InstallOutcome::Replaced);
            }
            // The delay lets this instance exit, or the new one would only focus it.
            crate::host_env::host(std::process::Command::new("sh"))
                .args(["-c", "sleep 2; open \"$1\"", "sh"])
                .arg(bundle)
                .spawn()
                .map_err(|e| format!("Updated, but Loors could not be restarted: {e}"))?;
            return Ok(InstallOutcome::Restarting);
        }
        if let Some(parent) = installer_path.parent() {
            crate::host_env::host(std::process::Command::new("open"))
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Could not open the download folder: {e}"))?;
        }
        Ok(InstallOutcome::Manual)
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
            let current_path = std::path::PathBuf::from(&current_appimage);
            if let Some(parent) = current_path.parent().filter(|_| is_appimage) {
                let replace = || -> std::io::Result<()> {
                    let staged = tempfile::NamedTempFile::new_in(parent)?;
                    fs::copy(installer_path, staged.path())?;
                    staged.as_file().sync_all()?;
                    staged.persist(&current_path)?;
                    Ok(())
                };
                // The new AppImage must start from a clean environment, not
                // with this one's bundled library paths.
                if replace().is_ok() {
                    if !relaunch {
                        return Ok(InstallOutcome::Replaced);
                    }
                    if crate::host_env::host(std::process::Command::new(&current_path))
                        .spawn()
                        .is_ok()
                    {
                        return Ok(InstallOutcome::Restarting);
                    }
                }
            }
        }
        if let Some(parent) = installer_path.parent() {
            crate::host_env::host(std::process::Command::new("xdg-open"))
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Could not open the installer folder: {e}"))?;
        }
        Ok(InstallOutcome::Manual)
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
    use crate::updater::config::{is_newer_version, select_asset};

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
            "loors-v1.2.3-aarch64-apple-darwin.tar.gz",
            "Loors_1.2.3_aarch64.app.tar.gz",
            "Loors_1.2.3_amd64.AppImage.sig",
            "Loors_1.2.3_amd64.AppImage",
        ].map(|name| serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/owner/repo/releases/download/v1.2.3/{name}"),
        }));
        let selected = |os, arch| select_asset(&assets, os, arch).map(|(name, _, _)| name);

        assert_eq!(
            selected("macos", "aarch64").as_deref(),
            Some("Loors_1.2.3_aarch64.app.tar.gz")
        );
        assert_eq!(selected("macos", "x86_64"), None);
        assert_eq!(
            selected("linux", "x86_64").as_deref(),
            Some("Loors_1.2.3_amd64.AppImage")
        );
        assert_eq!(selected("linux", "aarch64"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_mac_update_swaps_the_bundle_and_keeps_it_when_the_download_is_wrong() {
        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Loors.app");
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(bundle.join("Contents/version"), "old").unwrap();
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("Loors.app/Contents")).unwrap();
        fs::write(source.path().join("Loors.app/Contents/version"), "new").unwrap();
        let pack = |name: &str, entry: &str| {
            let archive = source.path().join(name);
            assert!(std::process::Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(source.path())
                .arg(entry)
                .status()
                .unwrap()
                .success());
            archive
        };
        fs::write(source.path().join("other"), "x").unwrap();
        let version = || fs::read_to_string(bundle.join("Contents/version")).unwrap();

        assert!(replace_app_bundle(&pack("bad.tar.gz", "other"), &bundle).is_err());
        assert_eq!(version(), "old");
        replace_app_bundle(&pack("good.tar.gz", "Loors.app"), &bundle).unwrap();
        assert_eq!(version(), "new");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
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
