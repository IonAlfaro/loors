//! The Python packages a step asks for, installed once in a folder of the project.

use super::{interpreter_for, workspace_root, Launch};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

/// A package requirement is a name with optional extras and version bounds. Anything that could
/// be an option, a URL, a path or a VCS reference is refused.
pub fn valid_package(spec: &str) -> bool {
    let spec = spec.trim();
    !spec.is_empty()
        && spec.len() <= 100
        && spec
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && spec.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_' | '-' | '[' | ']' | ',' | '<' | '>' | '=' | '!' | '~'
                )
        })
}

/// The folder (relative to the workspace) holding the packages of one requirement list.
pub(super) fn pylib_rel(packages: &[String]) -> String {
    format!(".loors/pylib/{}", package_hash(packages))
}

/// A short name for a requirement list, whatever the order of its entries.
pub(super) fn package_hash(packages: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&str> = packages.iter().map(|p| p.trim()).collect();
    sorted.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(sorted.join("\n").as_bytes());
    hex::encode(hasher.finalize())[..16].to_string()
}

/// Installs `launch.packages` into the workspace folder named by `pylib_rel` unless an earlier
/// install of the same list finished. Docker installs run in a throwaway container that does
/// have network; the session that uses the packages keeps its own network setting.
pub(super) async fn ensure_packages(
    launch: &Launch,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if launch.packages.is_empty() {
        return Ok(());
    }
    for spec in &launch.packages {
        if !valid_package(spec) {
            return Err(format!(
                "'{spec}' is not a valid package requirement (use names such as numpy or pandas>=2)."
            ));
        }
    }
    let root = workspace_root(launch)?;
    let rel = pylib_rel(&launch.packages);
    let (target, marker) = match &launch.env_root {
        Some(env) => (
            env.clone(),
            env.join(format!(".loors-pkgs-{}", package_hash(&launch.packages))),
        ),
        None => {
            let target = root.join(&rel);
            let marker = target.join(".loors-installed");
            (target, marker)
        }
    };
    if marker.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&target).map_err(|e| format!("Could not create {rel}: {e}"))?;
    let in_docker = !launch.docker_image.trim().is_empty();
    let mut cmd;
    if in_docker {
        let host = root
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        cmd = crate::host_env::host(Command::new("docker"));
        cmd.arg("run")
            .arg("--rm")
            .arg("-v")
            .arg(format!("{host}:/workspace"))
            .arg("-w")
            .arg("/workspace")
            .arg(launch.docker_image.trim())
            .arg(interpreter_for(launch, true));
    } else {
        cmd = crate::host_env::host(Command::new(interpreter_for(launch, false)));
        cmd.current_dir(&root);
    }
    cmd.args([
        "-m",
        "pip",
        "install",
        "--disable-pip-version-check",
        "--no-input",
        "--quiet",
    ]);
    if launch.env_root.is_none() {
        cmd.arg("--target").arg(&rel);
    }
    cmd.arg("--");
    for spec in &launch.packages {
        cmd.arg(spec.trim());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not start the package install ({e})."))?;
    let work = child.wait_with_output();
    tokio::pin!(work);
    let deadline = tokio::time::sleep(Duration::from_secs(900));
    tokio::pin!(deadline);
    let output = loop {
        tokio::select! {
            result = &mut work => break result.map_err(|e| format!("The package install failed: {e}"))?,
            _ = &mut deadline => return Err("Installing the packages took longer than 15 minutes.".into()),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err("stopped".into());
                }
            }
        }
    };
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        let tail: String = why
            .chars()
            .rev()
            .take(1500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(format!(
            "Installing {} failed (the install needs network access{}): {}",
            launch.packages.join(", "),
            if in_docker {
                ", and Docker running"
            } else {
                ""
            },
            tail.trim()
        ));
    }
    std::fs::write(&marker, b"ok").map_err(|e| format!("Could not record the install: {e}"))?;
    Ok(())
}
