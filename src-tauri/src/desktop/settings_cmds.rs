use super::*;

#[tauri::command]
pub(super) fn get_app_version() -> String {
    updater::current_app_version()
}

#[tauri::command]
pub(super) async fn get_mcp_servers() -> Result<Vec<SavedMcpServer>, String> {
    tokio::task::spawn_blocking(mcp::public_mcp_servers)
        .await
        .map_err(|_| "MCP configuration worker failed".to_string())
}

#[tauri::command]
pub(super) async fn save_mcp_servers(servers: Vec<SavedMcpServer>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || mcp::save_public_mcp_servers(&servers))
        .await
        .map_err(|_| "MCP configuration worker failed".to_string())?
}

#[tauri::command]
pub(super) async fn get_update_repo() -> Result<String, String> {
    tokio::task::spawn_blocking(get_update_repo_blocking)
        .await
        .map_err(|e| format!("get_update_repo worker failed: {e}"))
}

pub(super) fn get_update_repo_blocking() -> String {
    updater::configured_update_repo().unwrap_or_default()
}

#[tauri::command]
pub(super) async fn set_update_repo(repo: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || set_update_repo_blocking(repo))
        .await
        .map_err(|e| format!("set_update_repo worker failed: {e}"))?
}

pub(super) fn set_update_repo_blocking(repo: String) -> Result<(), String> {
    updater::save_update_repo(&repo)
}

#[tauri::command]
pub(super) async fn check_app_update(
    repo: Option<String>,
) -> Result<updater::UpdateCheckResult, String> {
    updater::check_for_updates(repo).await
}

#[tauri::command]
pub(super) async fn install_app_update(
    app: AppHandle,
    expected_version: String,
) -> Result<bool, String> {
    static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let guard = INSTALL_LOCK
        .try_lock()
        .map_err(|_| "An update is already in progress.".to_string())?;

    let release = updater::check_for_updates(None).await?;
    if !release.update_available || release.latest_version != expected_version {
        return Err("The available version has changed. Check for updates again.".into());
    }
    let installer = updater::download_update_installer(&release, |ev| {
        let _ = app.emit("loors://update-progress", ev);
    })
    .await?;

    let should_exit = updater::launch_installer(&installer.path)?;
    if cfg!(target_os = "windows") || !should_exit {
        let _ = installer.directory.keep();
    }
    if should_exit {
        tokio::spawn(async move {
            let _guard = guard;
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            app.exit(0);
        });
    }
    Ok(should_exit)
}

#[tauri::command]
pub(super) async fn get_shell_isolation() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(crate::get_shell_isolation_blocking)
        .await
        .map_err(|e| format!("get_shell_isolation worker failed: {e}"))
}

#[tauri::command]
pub(super) async fn get_web_fetch_settings() -> Result<tools::WebFetchSettings, String> {
    tokio::task::spawn_blocking(tools::load_web_fetch_settings)
        .await
        .map_err(|_| "Settings worker failed".to_string())
}

#[tauri::command]
pub(super) async fn set_web_fetch_settings(
    settings: tools::WebFetchSettings,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || tools::save_web_fetch_settings(&settings))
        .await
        .map_err(|_| "Settings worker failed".to_string())?
}

#[tauri::command]
pub(super) async fn set_shell_isolation(
    mode: tools::commands::ShellIsolation,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || tools::commands::save_shell_isolation(mode))
        .await
        .map_err(|_| "Settings worker failed".to_string())?
}

#[tauri::command]
pub(super) async fn get_cloud_providers(
) -> Result<Vec<inference::cloud::CloudProviderConfig>, String> {
    tokio::task::spawn_blocking(inference::cloud::public_cloud_providers)
        .await
        .map_err(|_| "Provider configuration worker failed".to_string())
}

#[tauri::command]
pub(super) async fn save_cloud_providers(
    providers: Vec<inference::cloud::CloudProviderConfig>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || inference::cloud::save_public_cloud_providers(&providers))
        .await
        .map_err(|_| "Provider configuration worker failed".to_string())?
}

#[tauri::command]
pub(super) async fn fetch_cloud_provider_models(
    provider: inference::cloud::CloudProviderConfig,
) -> Result<Vec<String>, String> {
    inference::cloud::fetch_public_provider_models(provider).await
}

/// The models in use right now and who uses them (the rail's memory and cloud icons).
#[tauri::command]
pub(super) fn get_model_uses() -> Vec<inference::model_uses::ModelUse> {
    inference::model_uses::snapshot()
}

/// What each cloud provider has been used for lately (tokens by hour, rate limits, limits hit).
#[tauri::command]
pub(super) fn get_provider_usage() -> Vec<inference::cloud::ProviderUsage> {
    inference::cloud::provider_usage()
}

#[tauri::command]
pub(super) fn chatgpt_status() -> inference::cloud::ChatGptStatus {
    inference::cloud::chatgpt_status()
}

/// Signs in with ChatGPT in the system browser and waits for it to come back.
#[tauri::command]
pub(super) async fn chatgpt_sign_in() -> Result<inference::cloud::ChatGptStatus, String> {
    inference::cloud::chatgpt_sign_in(open_openai_page).await
}

#[tauri::command]
pub(super) fn chatgpt_cancel_sign_in() {
    inference::cloud::cancel_chatgpt_sign_in();
}

#[tauri::command]
pub(super) async fn chatgpt_sign_out() -> Result<inference::cloud::ChatGptStatus, String> {
    inference::cloud::chatgpt_sign_out().await
}

/// Opens an OpenAI sign-in page in the system browser (and nothing else).
fn open_openai_page(url: &str) -> Result<(), String> {
    if !url.starts_with("https://auth.openai.com/") {
        return Err("Refusing to open an unexpected sign-in address.".into());
    }
    #[cfg(windows)]
    {
        use windows::core::{w, PCWSTR};
        use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 buffer that outlives the call; the remaining arguments are constants or None.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return Err("Windows could not open the browser for the ChatGPT sign-in.".into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        crate::host_env::host(std::process::Command::new(opener))
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open the browser for the ChatGPT sign-in: {e}"))
    }
}
