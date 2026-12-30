//! Starts Chromium with a profile of its own.

use super::cdp::PersistentBrowser;
use super::portable::{ensure_portable_browser, find_system_browser, pick_free_port};
use super::wait_for_page_target_checked;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
#[cfg(target_os = "linux")]
use std::time::Duration;
use tokio::process::Command;

pub(super) fn normalize_browser_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "about:blank".to_string();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("about:")
        || trimmed.starts_with("file://")
    {
        return trimmed.to_string();
    }
    if trimmed.starts_with("localhost")
        || trimmed.starts_with("127.0.0.1")
        || trimmed.starts_with("0.0.0.0")
    {
        return format!("http://{trimmed}");
    }
    if !trimmed.contains(' ') && trimmed.contains('.') {
        return format!("https://{trimmed}");
    }
    let encoded: String = trimmed
        .chars()
        .map(|c| match c {
            ' ' => "+".to_string(),
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            other => format!("%{:02X}", other as u32),
        })
        .collect();
    format!("https://www.google.com/search?q={encoded}")
}

pub(super) fn choose_profile_dir(port: u16) -> (PathBuf, bool) {
    if cfg!(test) {
        let dir = std::env::temp_dir().join(format!("loors-cdp-{port}"));
        let _ = fs::create_dir_all(&dir);
        return (dir, false);
    }
    if let Some(base) = dirs::data_local_dir() {
        let dir = base.join("loors").join("browser-profile");
        if fs::create_dir_all(&dir).is_ok() {
            return (dir, true);
        }
    }
    let dir = std::env::temp_dir().join(format!("loors-cdp-{port}"));
    let _ = fs::create_dir_all(&dir);
    (dir, false)
}

pub(super) async fn spawn_browser_with_profile(
    browser_bin: &Path,
    port: u16,
    profile_dir: PathBuf,
    persistent_profile: bool,
    vw: u32,
    vh: u32,
) -> Result<PersistentBrowser, String> {
    let is_headless_shell = browser_bin
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase().contains("headless-shell"))
        .unwrap_or(false);

    let mut cmd = crate::host_env::host(Command::new(browser_bin));
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if !is_headless_shell {
        cmd.arg("--headless=new");
    }
    // Keep Chromium sandbox enabled; fail startup if the host cannot support it.
    // WebGL runs on the software renderer: without it every 3D page the agent checks would
    // fail to create a context, which reads as a broken page.
    cmd.args([
        "--use-angle=swiftshader",
        "--enable-unsafe-swiftshader",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--remote-debugging-address=127.0.0.1",
        &format!("--window-size={vw},{vh}"),
        &format!("--remote-debugging-port={port}"),
        &format!("--user-data-dir={}", profile_dir.display()),
        "about:blank",
    ])
    .stdout(Stdio::null())
    .stderr(if cfg!(target_os = "linux") {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .kill_on_drop(true);
    crate::process_guard::die_with_app(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start browser ({}): {e}", browser_bin.display()))?;
    crate::process_guard::bind_to_app_lifetime(&child);

    #[cfg(target_os = "linux")]
    let stderr = child.stderr.take().map(|mut stream| {
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut prefix = Vec::new();
            let _ = (&mut stream).take(8192).read_to_end(&mut prefix).await;
            // Continue draining while Chrome runs so a full pipe cannot block it.
            let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
            prefix
        })
    });

    let (target_id, ws_url) = match wait_for_page_target_checked(port, Some(&mut child)).await {
        Ok(res) => res,
        Err(err) => {
            let _ = child.kill().await;
            if !persistent_profile {
                let _ = fs::remove_dir_all(&profile_dir);
            }
            #[cfg(target_os = "linux")]
            if let Some(stderr) = stderr {
                if let Ok(Ok(output)) =
                    tokio::time::timeout(std::time::Duration::from_millis(250), stderr).await
                {
                    if let Some(hint) =
                        linux_browser_dependency_hint(&String::from_utf8_lossy(&output))
                    {
                        return Err(format!("{err} {hint}"));
                    }
                }
            }
            return Err(err);
        }
    };

    let detached = matches!(child.try_wait(), Ok(Some(status)) if status.success());
    Ok(PersistentBrowser {
        child,
        detached,
        port,
        headless: true,
        profile_dir,
        persistent_profile,
        ws_url,
        active_target_id: target_id,
        current_url: "about:blank".to_string(),
        last_page_url: String::new(),
        viewport_width: vw,
        viewport_height: vh,
        device_scale_factor: 1.0,
        actor: None,
        session_tabs: HashMap::new(),
        session_active_tab: HashMap::new(),
        watcher: None,
        tab_refs: HashMap::new(),
        tab_labels: HashMap::new(),
        next_tab_label: 1,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_browser_dependency_hint(stderr: &str) -> Option<String> {
    let library = stderr.lines().find_map(|line| {
        let (_, diagnostic) = line.split_once("error while loading shared libraries: ")?;
        let (library, _) = diagnostic.split_once(": cannot open shared object file")?;
        (!library.is_empty()
            && library.len() <= 128
            && library
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte)))
        .then_some(library)
    })?;
    let package = match library {
        "libasound.so.2" => "libasound2t64 (libasound2 on older Ubuntu/Debian)",
        "libnspr4.so" => "libnspr4",
        "libnss3.so" | "libnssutil3.so" => "libnss3",
        _ => return Some(format!("Missing shared library {library}. Install the package that provides it, or use the Loors distribution package.")),
    };
    Some(format!(
        "Missing shared library {library}. On Ubuntu/Debian, install {package} and retry."
    ))
}

#[cfg(test)]
#[test]
pub(super) fn linux_browser_dependency_hint_maps_loader_errors() {
    let diagnostic = |library| {
        format!(
        "chrome: error while loading shared libraries: {library}: cannot open shared object file: No such file or directory"
    )
    };
    assert!(linux_browser_dependency_hint(&diagnostic("libasound.so.2"))
        .unwrap()
        .contains("libasound2t64"));
    assert!(linux_browser_dependency_hint(&diagnostic("libnssutil3.so"))
        .unwrap()
        .contains("libnss3"));
    assert!(linux_browser_dependency_hint(&diagnostic("libother.so"))
        .unwrap()
        .contains("libother.so"));
    assert!(linux_browser_dependency_hint("No usable sandbox").is_none());
    assert!(linux_browser_dependency_hint(&diagnostic("/private/file")).is_none());
}

pub(super) async fn start_persistent_browser(
    width: u32,
    height: u32,
) -> Result<PersistentBrowser, String> {
    let browser_bin = match find_system_browser() {
        Some(path) => path,
        None => ensure_portable_browser().await?,
    };
    let vw = width.clamp(360, 2400);
    let vh = height.clamp(300, 1600);
    let port = pick_free_port()?;
    let (profile_dir, persistent_profile) = choose_profile_dir(port);

    match spawn_browser_with_profile(&browser_bin, port, profile_dir, persistent_profile, vw, vh)
        .await
    {
        Ok(b) => Ok(b),
        Err(first_err) if persistent_profile => {
            // Persistent profile may be locked by an orphaned browser instance — fall back cleanly to an isolated temp profile
            let fallback_port = pick_free_port()?;
            let temp_dir = std::env::temp_dir().join(format!("loors-cdp-{fallback_port}"));
            let _ = fs::create_dir_all(&temp_dir);
            spawn_browser_with_profile(&browser_bin, fallback_port, temp_dir, false, vw, vh)
                .await
                .map_err(|e| format!("{first_err} (fallback also failed: {e})"))
        }
        Err(err) => Err(err),
    }
}
