//! The agent's commands and file references when strict isolation is on.

#[cfg(target_os = "linux")]
use super::history::is_image_attachment;
#[cfg(windows)]
use super::types::{AgentChatState, AgentTurnState};
use crate::text::truncate;
#[cfg(windows)]
use serde::Deserialize;
#[cfg(windows)]
use serde_json::Value;
#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(all(test, target_os = "linux"))]
use std::fs;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::Arc;

// Read project references once, using the restricted descriptor reader.
// Never pass an isolated attachment path to a parser or vision provider that
// would reopen it independently after validation.
#[cfg(target_os = "linux")]
pub(super) fn load_isolated_text_references(
    workspace: &str,
    paths: &[String],
) -> Result<HashMap<String, String>, String> {
    if paths.len() > 8 {
        return Err("At most eight text references are allowed".into());
    }
    let root = crate::tools::workspace_root(workspace)?;
    let mut result = HashMap::new();
    for path in paths {
        if path.len() > 4096 || path.chars().any(char::is_control) || is_image_attachment(path) {
            return Err("Invalid or unsupported isolated attachment path".into());
        }
        let requested = Path::new(path);
        let relative = if requested.is_absolute() {
            requested
                .strip_prefix(&root)
                .map_err(|_| "Reference outside authorized workspace")?
        } else {
            requested
        };
        // Exclude hidden project metadata and common credential files from
        // automatic context inclusion, even when a path was selected.
        if relative.components().any(|c| {
            let name = c.as_os_str().to_string_lossy().to_ascii_lowercase();
            name != "."
                && (name.starts_with('.')
                    || matches!(
                        name.as_str(),
                        "credentials.json" | "secrets.json" | "secrets.yml" | "secrets.yaml"
                    ))
        }) {
            return Err(
                "Hidden files and known credential paths are excluded from automatic context"
                    .into(),
            );
        }
        if result.contains_key(path) {
            continue;
        }
        let content = crate::tools::isolated_read_text_with_limit(&root, relative, 64 * 1024)?;
        if content.contains('\0') {
            return Err("Binary references are not supported in isolated mode".into());
        }
        result.insert(path.clone(), truncate(&content, 4000));
    }
    Ok(result)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
pub(super) fn isolated_text_references_reject_external_and_hidden_files() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::write(root.join("local.txt"), "project text").unwrap();
    fs::write(root.join(".env"), "secret").unwrap();
    fs::write(outside.path().join("external.txt"), "outside").unwrap();
    symlink(outside.path().join("external.txt"), root.join("linked.txt")).unwrap();
    let workspace = root.to_str().unwrap();
    assert_eq!(
        load_isolated_text_references(workspace, &["local.txt".into()]).unwrap()["local.txt"],
        "project text"
    );
    for path in [".env", "linked.txt", "../external.txt", "image.png"] {
        assert!(load_isolated_text_references(workspace, &[path.into()]).is_err());
    }
}

#[cfg(windows)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IsolatedAgentRequest {
    pub(super) command: String,
    pub(super) files: Vec<String>,
}

#[cfg(windows)]
pub(super) fn confirm_isolated_agent_execution(
    root: &Path,
    files: &[String],
    script: &str,
    spanish: bool,
) -> bool {
    use std::os::windows::ffi::OsStrExt;
    // Serialize all text with visible escape sequences, including Unicode
    // controls. Reject an oversized dialog instead of truncating approval.
    fn escaped(value: &str) -> String {
        value.chars().flat_map(char::escape_default).collect()
    }
    let Some(root) = root.to_str() else {
        return false;
    };
    // Only the display form changes; the verified canonical path remains
    // untouched. Keep non-ASCII and control characters visibly escaped.
    let root = root
        .strip_prefix(r"\\?\")
        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(root);
    let path_display = |value: &str| {
        value
            .chars()
            .map(|c| {
                if c.is_ascii() && !c.is_ascii_control() {
                    c.to_string()
                } else {
                    c.escape_default().to_string()
                }
            })
            .collect::<String>()
    };
    let project = path_display(root);
    let files = files
        .iter()
        .map(|name| path_display(name))
        .collect::<Vec<_>>()
        .join("\n");
    let script = escaped(script);
    let message = if spanish {
        format!("¿Ejecutar este script de PowerShell en un entorno aislado?\n\nProyecto: {project}\n\nArchivos autorizados para proponer cambios:\n{files}\n\nScript (caracteres especiales escapados):\n{script}\n\nSolo se copian los archivos indicados. La salida puede enviarse al modelo configurado. No se aplicará ningún cambio al proyecto sin una aprobación independiente.")
    } else {
        format!("Run this PowerShell script in isolation?\n\nProject: {project}\n\nFiles authorized for proposed changes:\n{files}\n\nScript (escaped):\n{script}\n\nOnly the listed files are copied into isolation. Output may be sent to the configured model. No project changes will be applied without separate approval.")
    };
    if message.encode_utf16().count() > 6000 {
        return false;
    }
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return false;
    }
    struct Gate;
    impl Drop for Gate {
        fn drop(&mut self) {
            ACTIVE.store(false, Ordering::Release);
        }
    }
    let _gate = Gate;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    let text: Vec<u16> = std::ffi::OsStr::new(&message)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let caption: Vec<u16> = ("Loors — Isolated execution")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that outlive the blocking MessageBoxW call; a null owner window is allowed.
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
pub(super) async fn run_isolated_agent_command(
    owner: &AgentChatState,
    turn: &AgentTurnState,
    session: &str,
    workspace: &str,
    args: &Value,
    cancel: &Arc<AtomicBool>,
    spanish: bool,
) -> Result<(String, bool, i32), String> {
    let request: IsolatedAgentRequest =
        serde_json::from_value(args.clone()).map_err(|_| "Invalid isolated command request")?;
    if request.command.is_empty()
        || request.command.len() > 4096
        || request.files.is_empty()
        || request.files.len() > 16
    {
        return Err("Isolated command or file count exceeds review limits.".into());
    }
    let pending = crate::tools::commands::propose_appcontainer_lifecycle(
        PathBuf::from(workspace), request.files, request.command, cancel.clone(),
        move |root, files, script| confirm_isolated_agent_execution(root, files, script, spanish),
    ).await.map_err(|error| {
        log::warn!("Isolated execution failed: {error}");
        "Isolated execution was denied, failed or cancelled. No proposals were applied. Use another advertised tool if appropriate.".to_owned()
    })?;
    let paths = pending
        .changed_paths()
        .into_iter()
        .map(|path| {
            let operation = pending
                .review(path)
                .map(|(operation, _, _)| operation)
                .unwrap_or("unknown");
            format!("{operation}: {path}")
        })
        .collect::<Vec<_>>();
    let output = format!(
        "AppContainer exit code: {}\nstdout{}:\n{}\nstderr{}:\n{}",
        pending.output.exit_code,
        if pending.output.stdout_truncated {
            " (truncated)"
        } else {
            ""
        },
        truncate(&String::from_utf8_lossy(&pending.output.stdout), 2000),
        if pending.output.stderr_truncated {
            " (truncated)"
        } else {
            ""
        },
        truncate(&String::from_utf8_lossy(&pending.output.stderr), 2000)
    );
    let exit_code = pending.output.exit_code as i32;
    if paths.is_empty() {
        return Ok((
            format!("{output}\nNo selected file changes proposed. Project unchanged."),
            false,
            exit_code,
        ));
    }
    let count = owner.register_isolated_changes(session, turn, pending)?;
    Ok((format!("{} isolated file changes pending review:\n{}\nNo changes applied. Stop and wait for the user.",
        count, paths.join("\n")), true, exit_code))
}
