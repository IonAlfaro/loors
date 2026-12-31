//! System notifications, and which of them the user wants.

use crate::notifications;
use tauri::{AppHandle, Manager};
#[cfg(not(windows))]
use tauri_plugin_notification::NotificationExt;

pub(super) static NOTIFICATION_PREFS: std::sync::OnceLock<std::sync::Mutex<notifications::Prefs>> =
    std::sync::OnceLock::new();

pub(super) fn notification_prefs() -> &'static std::sync::Mutex<notifications::Prefs> {
    NOTIFICATION_PREFS.get_or_init(|| std::sync::Mutex::new(notifications::load()))
}

/// Shows a system toast for an event, unless notifications are off or the person is looking at the window.
pub(super) fn show_notification(
    app: &AppHandle,
    payload: &str,
    toast: fn(&serde_json::Value, &notifications::Prefs) -> Option<notifications::Toast>,
) {
    let prefs = notification_prefs()
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default();
    if !prefs.enabled {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
        return;
    };
    let Some(toast) = toast(&value, &prefs) else {
        return;
    };
    if prefs.only_when_unfocused {
        let looking = app
            .get_webview_window("main")
            .is_some_and(|w| w.is_focused().unwrap_or(false) && !w.is_minimized().unwrap_or(false));
        if looking {
            return;
        }
    }
    show_toast(app, &toast);
}

/// Windows: a toast sent from this process (a window with its own identity) is registered by
/// Windows but not popped up, while the same toast sent by a short-lived PowerShell is. So hand it
/// to a hidden PowerShell, with a long duration (~25 s) so a person who looked away still sees it.
/// The text travels in environment variables, never inside the script.
#[cfg(windows)]
pub(super) fn show_toast(app: &AppHandle, toast: &notifications::Toast) {
    use std::os::windows::process::CommandExt;
    const SCRIPT: &str = r#"
# Register the app identity (name shown on the toast) for this user; needs no installer.
$key = 'HKCU:\Software\Classes\AppUserModelId\' + $env:LOORS_TOAST_APPID
if (-not (Test-Path $key)) { New-Item -Path $key -Force | Out-Null }
Set-ItemProperty -Path $key -Name DisplayName -Value 'Loors'
if ($env:LOORS_TOAST_ICON -and (Test-Path $env:LOORS_TOAST_ICON)) { Set-ItemProperty -Path $key -Name IconUri -Value $env:LOORS_TOAST_ICON; Set-ItemProperty -Path $key -Name IconBackgroundColor -Value 'FF03051A' }
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$root = $xml.CreateElement('toast'); $root.SetAttribute('duration', 'long')
$visual = $xml.CreateElement('visual'); $binding = $xml.CreateElement('binding'); $binding.SetAttribute('template', 'ToastGeneric')
foreach ($text in @($env:LOORS_TOAST_TITLE, $env:LOORS_TOAST_BODY)) {
  $node = $xml.CreateElement('text'); $node.AppendChild($xml.CreateTextNode($text)) | Out-Null; $binding.AppendChild($node) | Out-Null
}
$visual.AppendChild($binding) | Out-Null; $root.AppendChild($visual) | Out-Null
$audio = $xml.CreateElement('audio'); $audio.SetAttribute('silent', 'true'); $root.AppendChild($audio) | Out-Null
$xml.AppendChild($root) | Out-Null
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($env:LOORS_TOAST_APPID).Show([Windows.UI.Notifications.ToastNotification]::new($xml))
# The toast's own audio is not reliably played for an app registered this way, so play the
# system notification sound (the one chosen in Windows sound settings) directly.
$wav = (Get-ItemProperty 'HKCU:\AppEvents\Schemes\Apps\.Default\Notification.Default\.Current' -ErrorAction SilentlyContinue).'(default)'
if ($wav) { $wav = [Environment]::ExpandEnvironmentVariables($wav) }
if ($wav -and (Test-Path $wav)) { try { (New-Object System.Media.SoundPlayer $wav).PlaySync() } catch {} }
"#;
    // Windows caches the icon of an app identity the first time it shows a toast for it, so the
    // toasts use their own identity (registered with the icon from the start) rather than the
    // window's, which had already been cached without one.
    let app_id = format!("{}.notify", app.config().identifier);
    let icon = toast_icon_path();
    let spawned = crate::host_env::host(std::process::Command::new("powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            SCRIPT,
        ])
        .env("LOORS_TOAST_TITLE", &toast.title)
        .env("LOORS_TOAST_BODY", &toast.body)
        .env("LOORS_TOAST_APPID", app_id)
        .env("LOORS_TOAST_ICON", icon.unwrap_or_default())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
    if let Err(error) = spawned {
        log::warn!("The system notification could not be shown: {error}");
    }
}

/// Windows takes the toast's logo from a file on disk, so the bundled icon is written once next to
/// the other Loors data and its path registered with the app identity.
#[cfg(windows)]
fn toast_icon_path() -> Option<std::path::PathBuf> {
    const ICON: &[u8] = include_bytes!("../../icons/icon.png");
    let path = crate::paths::loors_data_dir().join("notification-icon.png");
    if std::fs::read(&path).as_deref().ok() != Some(ICON) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(&path, ICON).ok()?;
    }
    Some(path)
}

#[cfg(not(windows))]
pub(super) fn show_toast(app: &AppHandle, toast: &notifications::Toast) {
    if let Err(error) = app
        .notification()
        .builder()
        .title(&toast.title)
        .body(&toast.body)
        .show()
    {
        log::warn!("The system notification could not be shown: {error}");
    }
}

#[tauri::command]
pub(super) fn get_notification_prefs() -> notifications::Prefs {
    notification_prefs()
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default()
}

#[tauri::command]
pub(super) fn set_notification_prefs(prefs: notifications::Prefs) -> Result<(), String> {
    notifications::save(&prefs)?;
    if let Ok(mut current) = notification_prefs().lock() {
        *current = prefs;
    }
    Ok(())
}
