use super::*;

// Counts only. The frontend can query after startup if it missed the
// event. No caller-supplied path, no plaintext and no restoration.
#[tauri::command]
pub(super) async fn get_appcontainer_recovery_inventory() -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            serde_json::to_value(tools::commands::appcontainer_recovery_inventory())
                .map_err(|_| "Cannot serialize recovery inventory".to_owned())
        })
        .await
        .map_err(|_| "Recovery inventory unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        Ok(serde_json::Value::Null)
    }
}

// Read-only metadata; no project path, file content or restore authority.
#[tauri::command]
pub(super) async fn list_appcontainer_recovery_records() -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            serde_json::to_value(tools::commands::appcontainer_recovery_listing())
                .map_err(|_| "Cannot serialize recovery records".to_owned())
        })
        .await
        .map_err(|_| "Recovery records unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        Ok(serde_json::Value::Null)
    }
}

// A dedicated picker accepts no path from IPC. The journal's stored path
// is compared only after the user has selected a project.
#[cfg(windows)]
pub(super) async fn pick_recovery_project() -> Result<Option<std::path::PathBuf>, String> {
    pick_recovery_directory(false).await
}

#[cfg(windows)]
pub(super) async fn pick_recovery_directory(
    export: bool,
) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    let Some(_open) = super::picker_guard::PickerOpen::acquire() else {
        return Ok(None);
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: `buffer` is a writable UTF-16 buffer and its exact length in elements is passed;
    // the result is checked against that length before use.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if len == 0 || len as usize >= buffer.len() {
        return Err("Windows system directory unavailable".into());
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]));
    let windows = system.parent().ok_or("Windows directory unavailable")?;
    let executable = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    if !executable.is_file() {
        return Err("Recovery folder picker unavailable".into());
    }
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.FolderBrowserDialog
$d.Description = 'Select the original project for recovery review / Selecciona el proyecto original'
$d.ShowNewFolderButton = $false
$f = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
try {
    if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {
        [Console]::Write($d.SelectedPath)
    }
} finally { $d.Dispose(); $f.Dispose() }
"#;
    // Both descriptions are fixed strings, never caller-supplied script.
    let script = if export {
        script.replace(
            "Select the original project for recovery review / Selecciona el proyecto original",
            "Select a folder for the unencrypted recovery copy / Selecciona una carpeta para la copia sin cifrar",
        )
    } else {
        script.to_owned()
    };
    let mut cmd = crate::host_env::host(tokio::process::Command::new(executable));
    cmd.args(["-NoProfile", "-STA", "-Command", &script])
        .current_dir(&system)
        .env_clear()
        .env("SystemRoot", windows)
        .env("WINDIR", windows)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x0800_0000);
    for key in ["USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"] {
        if let Some(value) = crate::host_env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let output = cmd
        .output()
        .await
        .map_err(|_| "Recovery folder picker unavailable".to_owned())?;
    if !output.status.success() || output.stdout.len() > 131072 {
        return Err("Recovery folder picker failed".into());
    }
    if output.stdout.is_empty() {
        return Ok(None);
    }
    let path = std::path::PathBuf::from(
        String::from_utf8(output.stdout).map_err(|_| "Invalid recovery project path")?,
    );
    if !path.is_absolute() {
        return Err("Invalid recovery project path".into());
    }
    Ok(Some(path))
}

// Shared gate for review and restoration. Only one native recovery
// interaction can run at a time, independently of frontend state.
#[cfg(windows)]
pub(super) static RECOVERY_INTERACTION_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
pub(super) struct RecoveryInteraction;
#[cfg(windows)]
impl RecoveryInteraction {
    pub(super) fn acquire() -> Result<Self, String> {
        if RECOVERY_INTERACTION_ACTIVE.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return Err("Recovery interaction already in progress".into());
        }
        Ok(Self)
    }
}
#[cfg(windows)]
impl Drop for RecoveryInteraction {
    fn drop(&mut self) {
        RECOVERY_INTERACTION_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
    }
}

// Review requests originate only in the main desktop webview. They never
// accept filesystem paths, replacement bytes, or model-supplied approvals.
#[tauri::command]
pub(super) fn list_isolated_change_reviews(
    window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Review unavailable".into());
    }
    #[cfg(windows)]
    {
        match agent_state.isolated_reviews.list(&session_id) {
            Ok(items) => serde_json::to_value(items).map_err(|_| "Review unavailable".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!([])),
            Err(_) => Err("Review unavailable".into()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (agent_state, session_id);
        Ok(serde_json::json!([]))
    }
}

#[tauri::command]
pub(super) fn read_isolated_change_review(
    window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>,
    session_id: String,
    id: String,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Review unavailable".into());
    }
    #[cfg(windows)]
    {
        let content = agent_state
            .isolated_reviews
            .review(&session_id, &id)
            .map_err(|_| "Review unavailable")?;
        serde_json::to_value(content).map_err(|_| "Review unavailable".into())
    }
    #[cfg(not(windows))]
    {
        let _ = (agent_state, session_id, id);
        Err("Review unavailable".into())
    }
}

#[tauri::command]
pub(super) fn reject_isolated_change_review(
    window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>,
    session_id: String,
    id: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Review unavailable".into());
    }
    #[cfg(windows)]
    {
        agent_state.with_idle_session(&session_id, || {
            agent_state
                .isolated_reviews
                .reject(&session_id, &id)
                .map_err(|_| "Review unavailable".into())
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (agent_state, session_id, id);
        Err("Review unavailable".into())
    }
}

#[cfg(windows)]
pub(super) fn confirm_isolated_change(
    path: &std::path::Path,
    operation: &str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> bool {
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    let prompt = match (operation, before.is_some(), after.is_some()) {
        ("create", false, true) => "Create this reviewed file?\n¿Crear el archivo revisado?",
        ("replace", true, true) => {
            "Apply the reviewed modification?\n¿Aplicar la modificación revisada?"
        }
        ("delete", true, false) => "Delete this reviewed file?\n¿Eliminar el archivo revisado?",
        _ => return false,
    };
    let describe = |bytes: Option<&[u8]>| match bytes {
        Some(bytes) => format!(
            "{} bytes\nSHA-256: {}",
            bytes.len(),
            hex::encode(Sha256::digest(bytes))
        ),
        None => "Absent / Ausente".to_owned(),
    };
    let mut message = std::ffi::OsString::from(prompt);
    message.push("\n\n");
    message.push(path.as_os_str());
    message.push(format!(
        "\n\nOriginal: {}\n\nResult / Resultado: {}\n\nAn encrypted recovery record will be saved.\nSe guardará un registro cifrado para deshacer el cambio.",
        describe(before),
        describe(after)
    ));
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — Isolated change review"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that outlive the blocking
    // MessageBoxW call; a null owner window is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            0x0004 | 0x0030 | 0x0100 | 0x40000,
        ) == 6
    }
}

#[tauri::command]
pub(super) async fn apply_isolated_change_review(
    window: tauri::WebviewWindow,
    app: AppHandle,
    session_id: String,
    id: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Review unavailable".into());
    }
    #[cfg(windows)]
    {
        let interaction = RecoveryInteraction::acquire()?;
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            let state = app.state::<AgentChatState>();
            state.with_idle_review(&session_id, || {
                state
                    .isolated_reviews
                    .apply_lifecycle(&session_id, &id, confirm_isolated_change)
                    .map_err(|error| match error.kind() {
                        std::io::ErrorKind::PermissionDenied => "Change not approved".into(),
                        std::io::ErrorKind::Interrupted => "Review cancelled".into(),
                        _ => "Change not applied; check current file and recovery inventory".into(),
                    })
            })
        })
        .await
        .map_err(|_| "Review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = (app, session_id, id);
        Err("Review unavailable".into())
    }
}

#[tauri::command]
pub(super) async fn inspect_appcontainer_recovery(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Option<&'static str>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::inspect_appcontainer_recovery(&id, &project).map(Some)
        })
        .await
        .map_err(|_| "Recovery review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

// A native confirmation is mandatory. A frontend boolean is not approval.
// The target shown here comes from the verified backend, not IPC input.
#[cfg(windows)]
pub(super) fn confirm_recovery_restore(
    path: &std::path::Path,
    operation: &str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> bool {
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    let prompt = match (operation, before.is_some(), after.is_some()) {
        ("replace", true, true) => {
            "Restore the original contents?\n¿Restaurar el contenido original?"
        }
        ("create", false, true) => "Recreate the deleted file?\n¿Recuperar el archivo eliminado?",
        ("delete", true, false) => {
            "Undo creation by deleting this file?\n¿Deshacer la creación eliminando este archivo?"
        }
        _ => return false,
    };
    let describe = |bytes: Option<&[u8]>| match bytes {
        Some(bytes) => format!(
            "{} bytes · SHA-256: {}",
            bytes.len(),
            hex::encode(Sha256::digest(bytes))
        ),
        None => "Absent / Ausente".to_owned(),
    };
    let mut message = std::ffi::OsString::from(prompt);
    message.push("\n\n");
    message.push(path.as_os_str());
    message.push(format!(
        "\n\nCurrent / Actual: {}\nAfter / Resultado: {}\n\nAn encrypted undo record will be saved.\nSe guardará un registro cifrado para deshacer la operación.",
        describe(before),
        describe(after)
    ));
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — File recovery"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that outlive the blocking
    // MessageBoxW call; a null owner window is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            0x0004 | 0x0030 | 0x0100 | 0x40000,
        ) == 6
    }
}

#[cfg(windows)]
pub(super) fn confirm_recovery_discard(path: &std::path::Path) -> bool {
    confirm_recovery_action(path, "discard")
}

#[cfg(windows)]
pub(super) fn confirm_recovery_export(path: &std::path::Path) -> bool {
    confirm_recovery_action(path, "export")
}

#[cfg(windows)]
pub(super) fn confirm_recovery_action(path: &std::path::Path, action: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    let mut message = std::ffi::OsString::from(if action == "export" {
        "Export an unencrypted copy of the original file to this location?\n¿Exportar una copia sin cifrar del archivo original a esta ubicación?\n\n"
    } else if action == "discard" {
        "Permanently delete the selected recovery backup for this file?\n¿Eliminar definitivamente la copia de recuperación seleccionada de este archivo?\n\n"
    } else {
        "Restore the original contents of this file?\n¿Restaurar el contenido original de este archivo?\n\n"
    });
    message.push(path.as_os_str());
    message.push(if action == "export" {
        "\n\nThe project and encrypted backup will be preserved. Protect the exported copy.\nSe conservarán el proyecto y la copia cifrada. Protege la copia exportada."
    } else if action == "discard" {
        "\n\nThe project file will not be modified, but this backup cannot be restored.\nEl archivo del proyecto no se modificará, pero esta copia dejará de estar disponible."
    } else {
        "\n\nA new encrypted undo record will be saved.\nSe conservará una nueva copia cifrada para deshacer la restauración."
    });
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — File recovery"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST.
    // No is the default; failure and cancellation both deny mutation.
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that outlive the blocking
    // MessageBoxW call; a null owner window is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            0x0004 | 0x0030 | 0x0100 | 0x40000,
        ) == 6
    }
}

// All native confirmation pages must be accepted before the first write.
#[cfg(windows)]
pub(super) fn confirm_recovery_batch(
    project: &std::path::Path,
    plan: &tools::commands::RecoveryBatchPlan,
) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    let Some(project) = project.to_str() else {
        return false;
    };
    let escaped = |s: &str| s.chars().flat_map(char::escape_default).collect::<String>();
    let pending: Vec<_> = plan
        .steps
        .iter()
        .filter(|step| step.status == "replacement_present")
        .collect();
    if plan.status != "ready_for_recheck" || pending.is_empty() || pending.len() > 512 {
        return false;
    }
    let skipped = plan.steps.len() - pending.len();
    let caption: Vec<u16> = "Loors — Batch recovery"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // Bound each page rather than truncating paths or hashes. No is default.
    for (index, step) in pending.iter().enumerate() {
        let operation = match step.inverse {
            "create" => "Recreate deleted file / Recuperar archivo eliminado",
            "delete" => "Undo creation by deleting file / Deshacer creación eliminando archivo",
            "replace" => "Restore original contents / Restaurar contenido original",
            _ => return false,
        };
        let message = format!(
            "Approve batch recovery step {}/{}? / ¿Autorizar paso {}/{}?\n\nProject / Proyecto: {}\nBatch / Lote: {}\nFile / Archivo: {}\n{}\n\nCurrent SHA-256: {}\nResult SHA-256: {}\n\nPreviously restored / Ya restaurados: {}\n\nNo file changes until all confirmations are accepted. A failure may leave a partial recovery; all original records are retained.\nNo se modificará ningún archivo hasta aceptar todas las confirmaciones. Un fallo puede dejar una restauración parcial; se conservan los registros originales.",
            index + 1,
            pending.len(),
            index + 1,
            pending.len(),
            escaped(project),
            plan.group_id,
            escaped(&step.relative),
            operation,
            step.current_sha256.as_deref().unwrap_or("Absent / Ausente"),
            step.restored_sha256.as_deref().unwrap_or("Absent / Ausente"),
            skipped
        );
        if message.encode_utf16().count() > 6000 {
            return false;
        }
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that outlive the
        // blocking MessageBoxW call; a null owner window is allowed.
        if unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                0x0004 | 0x0030 | 0x0100 | 0x40000,
            )
        } != 6
        {
            return false;
        }
    }
    true
}

#[cfg(windows)]
pub(super) fn valid_recovery_batch_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[tauri::command]
pub(super) async fn inspect_appcontainer_recovery_batch(
    window: tauri::WebviewWindow,
    group_id: String,
) -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !valid_recovery_batch_id(&group_id) {
            return Err("Invalid recovery batch ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::preflight_appcontainer_recovery_batch(&group_id, &project).map(Some)
        })
        .await
        .map_err(|_| "Recovery batch review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = group_id;
        Ok(None)
    }
}

#[tauri::command]
pub(super) async fn restore_appcontainer_recovery_batch(
    window: tauri::WebviewWindow,
    group_id: String,
    fingerprint: String,
) -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !valid_recovery_batch_id(&group_id)
            || fingerprint.len() != 64
            || !fingerprint
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Invalid recovery batch review".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            let root = tools::commands::authorize_workspace(&project)?;
            tools::commands::execute_appcontainer_recovery_batch(
                &group_id,
                &root,
                &fingerprint,
                |plan| confirm_recovery_batch(&root, plan),
            )
            .map(Some)
        })
        .await
        .map_err(|_| "Recovery batch restore unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = (group_id, fingerprint);
        Ok(None)
    }
}

#[tauri::command]
pub(super) async fn restore_appcontainer_recovery(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Option<&'static str>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::restore_any_appcontainer_recovery(
                &id,
                &project,
                confirm_recovery_restore,
            )
            .map(Some)
        })
        .await
        .map_err(|_| "Recovery restore unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

#[tauri::command]
pub(super) async fn discard_appcontainer_recovery(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Option<&'static str>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::discard_appcontainer_recovery(&id, &project, confirm_recovery_discard)
                .map(Some)
        })
        .await
        .map_err(|_| "Recovery record deletion unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

#[tauri::command]
pub(super) async fn export_appcontainer_recovery(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Option<&'static str>, String> {
    if window.label() != "main" {
        return Err("Recovery unavailable".into());
    }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(destination) = pick_recovery_directory(true).await? else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::export_appcontainer_recovery(
                &id,
                &destination,
                confirm_recovery_export,
            )
            .map(Some)
        })
        .await
        .map_err(|_| "Recovery export unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}
