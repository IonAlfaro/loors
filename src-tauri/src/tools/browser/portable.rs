//! Finds an installed browser, or downloads a portable one.

use serde_json::Value;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(in crate::tools) fn portable_browser_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("browser")
}

pub(in crate::tools) fn find_portable_browser() -> Option<PathBuf> {
    let root = portable_browser_dir().join("complete-v1");
    if !fs::symlink_metadata(&root).ok()?.is_dir() {
        return None;
    }
    let target_name = if cfg!(target_os = "windows") {
        "chrome-headless-shell.exe"
    } else {
        "chrome-headless-shell"
    };
    let binary = find_binary_recursive(&root, target_name, 4)?;
    if !fs::symlink_metadata(&binary).ok()?.is_file() {
        return None;
    }
    if !binary
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    Some(binary)
}

pub(in crate::tools) fn find_binary_recursive(
    dir: &Path,
    filename: &str,
    depth: usize,
) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case(filename))
                .unwrap_or(false)
            {
                return Some(path);
            }
        } else if path.is_dir() {
            if let Some(found) = find_binary_recursive(&path, filename, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

pub(in crate::tools) async fn ensure_portable_browser() -> Result<PathBuf, String> {
    if let Some(existing) = find_portable_browser() {
        return Ok(existing);
    }

    let platform = if cfg!(target_os = "windows") {
        "win64"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else {
            "mac-x64"
        }
    } else {
        "linux64"
    };

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(300))
        .user_agent("Loors-Desktop/0.1")
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let meta_url = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
    let meta_response = client
        .get(meta_url)
        .send()
        .await
        .map_err(|e| format!("Could not query Chrome for Testing: {e}"))?
        .error_for_status()
        .map_err(|e| format!("HTTP error while asking for Chrome for Testing: {e}"))?;
    let meta: Value =
        serde_json::from_str(&super::super::web::bounded_web_text(meta_response).await?)
            .map_err(|e| format!("Invalid Chrome metadata: {e}"))?;

    let download_url = meta
        .pointer("/channels/Stable/downloads/chrome-headless-shell")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("platform").and_then(|p| p.as_str()) == Some(platform))
        })
        .and_then(|item| item.get("url").and_then(|u| u.as_str()))
        .ok_or_else(|| format!("No chrome-headless-shell download found for '{platform}'."))?
        .to_string();

    let parsed = reqwest::Url::parse(&download_url).map_err(|_| "Invalid Chrome download URL")?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("storage.googleapis.com")
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !parsed.path().starts_with("/chrome-for-testing-public/")
    {
        return Err("Untrusted Chrome download URL".into());
    }
    let mut resp = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("Could not download chrome-headless-shell: {e}"))?
        .error_for_status()
        .map_err(|e| format!("HTTP error while downloading chrome-headless-shell: {e}"))?;

    const MAX_ZIP: usize = 256 * 1024 * 1024;
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > MAX_ZIP - bytes.len() {
            return Err("Chrome archive exceeds 256 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }

    let target_dir = portable_browser_dir();
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create directory {}: {e}", target_dir.display()))?;

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let staging = tempfile::Builder::new()
            .prefix(".chrome-stage-")
            .tempdir_in(&target_dir)
            .map_err(|e| e.to_string())?;
        let dir_clone = staging.path();
        let cursor = std::io::Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(cursor)
            .map_err(|e| format!("Invalid chrome-headless-shell ZIP: {e}"))?;
        if archive.len() > 4096 {
            return Err("Too many Chrome archive entries".into());
        }
        let mut remaining = 1024u64 * 1024 * 1024;
        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| format!("Could not read a ZIP entry: {e}"))?;
            let Some(enclosed) = file.enclosed_name().map(|p| p.to_path_buf()) else {
                return Err("Unsafe Chrome archive path".into());
            };
            if file
                .unix_mode()
                .map(|m| m & 0o170000 == 0o120000)
                .unwrap_or(false)
            {
                return Err("Symlink in Chrome archive".into());
            }
            if file.size() > remaining {
                return Err("Chrome extraction limit exceeded".into());
            }
            let out_path = dir_clone.join(enclosed);
            if file.is_dir() {
                fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut outfile = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&out_path)
                    .map_err(|e| format!("Could not create {}: {e}", out_path.display()))?;
                let copied = std::io::copy(
                    &mut std::io::Read::take(&mut file, remaining + 1),
                    &mut outfile,
                )
                .map_err(|e| format!("Could not extract {}: {e}", out_path.display()))?;
                if copied > remaining {
                    return Err("Chrome extraction limit exceeded".into());
                }
                remaining -= copied;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let is_exec = file.unix_mode().map(|m| (m & 0o111) != 0).unwrap_or(false)
                        || out_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(|s| s == "chrome-headless-shell")
                            .unwrap_or(false);
                    if is_exec {
                        fs::set_permissions(&out_path, fs::Permissions::from_mode(0o755))
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        let name = if cfg!(target_os = "windows") {
            "chrome-headless-shell.exe"
        } else {
            "chrome-headless-shell"
        };
        let binary = find_binary_recursive(dir_clone, name, 4)
            .ok_or("Chrome executable missing from archive")?;
        if !fs::symlink_metadata(&binary)
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("Invalid Chrome executable".into());
        }
        let destination = target_dir.join("complete-v1");
        match fs::rename(dir_clone, &destination) {
            Ok(()) => Ok(()),
            Err(_) if find_portable_browser().is_some() => Ok(()),
            Err(e) => Err(format!("Cannot publish Chrome installation: {e}")),
        }
    })
    .await
    .map_err(|e| format!("Browser extraction error: {e}"))??;

    find_portable_browser().ok_or_else(|| {
        "chrome-headless-shell was downloaded but the executable was not found after extraction."
            .to_string()
    })
}

pub(in crate::tools) fn find_system_browser() -> Option<PathBuf> {
    let candidates: Vec<&str> = if cfg!(target_os = "windows") {
        vec![
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ]
    } else {
        vec![
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
            "/usr/bin/brave",
        ]
    };

    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .or_else(find_portable_browser)
}

pub(in crate::tools) fn pick_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}
