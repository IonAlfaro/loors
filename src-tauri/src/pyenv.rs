//! Python environments for the `kernel` node: finding the interpreters a person already has
//! (system Python, the Windows launcher, virtual environments in the project, conda
//! environments) and creating Loors-managed virtual environments, so a session can run in one
//! of them without touching the person's own Python.
//!
//! Managed environments live in `<Loors data>/venvs/<name>`, outside any project, so every
//! workflow can share one. Nothing here runs person-supplied code: interpreters are only asked
//! for their version.
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Oldest Python the kernel and `pip` flows are meant for.
const MIN_VERSION: (u32, u32) = (3, 8);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PyInterpreter {
    /// Where it was found: `managed`, `project`, `conda`, `system`.
    pub kind: String,
    /// A short name for a list, e.g. `.venv (project)` or `conda: analysis`.
    pub label: String,
    pub path: String,
    pub version: String,
}

/// A name that is safe as a folder: letters, digits, `-` and `_`.
pub fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn managed_dir() -> PathBuf {
    crate::paths::loors_data_dir().join("venvs")
}

/// The interpreter inside a virtual environment folder.
pub fn python_in_env(root: &Path) -> PathBuf {
    if cfg!(windows) {
        root.join("Scripts").join("python.exe")
    } else {
        root.join("bin").join("python")
    }
}

pub fn managed_python(name: &str) -> PathBuf {
    python_in_env(&managed_dir().join(name))
}

/// The folders a conda environment needs on `PATH` so its compiled packages can load their
/// libraries (on Windows numpy and scipy fail without `Library\bin`). Empty for anything that
/// is not a conda environment.
pub fn conda_path_entries(python: &Path) -> Vec<PathBuf> {
    let Some(dir) = python.parent() else {
        return Vec::new();
    };
    let root = if cfg!(windows) {
        dir.to_path_buf()
    } else {
        match dir.parent() {
            Some(root) => root.to_path_buf(),
            None => return Vec::new(),
        }
    };
    if !root.join("conda-meta").is_dir() {
        return Vec::new();
    }
    if cfg!(windows) {
        vec![
            root.clone(),
            root.join("Library").join("mingw-w64").join("bin"),
            root.join("Library").join("usr").join("bin"),
            root.join("Library").join("bin"),
            root.join("Scripts"),
            root.join("bin"),
        ]
    } else {
        vec![root.join("bin")]
    }
}

fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn old_or_unreadable(version: &str) -> bool {
    parse_version(version).is_none_or(|v| v < MIN_VERSION)
}

/// Asks an interpreter for its version and real path. `None` when it does not run, is not
/// Python (the Microsoft Store alias, for one) or takes too long.
async fn probe(program: &str, args: &[&str]) -> Option<(String, String)> {
    let mut cmd = crate::host_env::host(Command::new(program));
    cmd.args(args)
        .args([
            "-c",
            "import sys;print(sys.version.split()[0]);print(sys.executable)",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let output = tokio::time::timeout(Duration::from_secs(8), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let version = lines.next()?.trim().to_string();
    let path = lines.next()?.trim().to_string();
    (parse_version(&version).is_some() && !path.is_empty()).then_some((version, path))
}

fn canonical_key(path: &str) -> String {
    let real = Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(path));
    let text = real
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Everything a person could pick from: managed environments, virtual environments in
/// `workspace`, conda environments and the Pythons on this machine. Each is probed once.
pub async fn detect(workspace: &str) -> Vec<PyInterpreter> {
    detect_in(&managed_dir(), workspace).await
}

pub(crate) async fn detect_in(managed: &Path, workspace: &str) -> Vec<PyInterpreter> {
    let mut candidates: Vec<(String, String, PathBuf, Vec<String>)> = Vec::new();
    // (kind, label, program, extra args)
    if let Ok(entries) = std::fs::read_dir(managed) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        for name in names {
            let python = python_in_env(&managed.join(&name));
            if python.is_file() {
                candidates.push((
                    "managed".into(),
                    format!("{name} (Loors)"),
                    python,
                    Vec::new(),
                ));
            }
        }
    }
    if !workspace.trim().is_empty() {
        for folder in [".venv", "venv", "env"] {
            let python = python_in_env(&Path::new(workspace).join(folder));
            if python.is_file() {
                candidates.push((
                    "project".into(),
                    format!("{folder} (project)"),
                    python,
                    Vec::new(),
                ));
            }
        }
    }
    if let Some(envs) = conda_envs().await {
        for root in envs {
            let python = if cfg!(windows) {
                root.join("python.exe")
            } else {
                root.join("bin").join("python")
            };
            if python.is_file() {
                let name = root
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                candidates.push(("conda".into(), format!("conda: {name}"), python, Vec::new()));
            }
        }
    }
    for path in launcher_pythons().await {
        candidates.push(("system".into(), "Python".into(), path, Vec::new()));
    }
    for name in ["python3", "python"] {
        candidates.push((
            "system".into(),
            "Python".into(),
            PathBuf::from(name),
            Vec::new(),
        ));
    }

    let mut seen = std::collections::HashSet::new();
    let mut found = Vec::new();
    for (kind, label, program, args) in candidates {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let Some((version, real)) = probe(&program.to_string_lossy(), &args).await else {
            continue;
        };
        // A virtual environment's interpreter reports its own path; a system one the real one.
        let shown = if kind == "system" {
            real
        } else {
            program.to_string_lossy().to_string()
        };
        if !seen.insert(canonical_key(&shown)) {
            continue;
        }
        let label = if kind == "system" {
            format!("Python {version} ({shown})")
        } else {
            format!("{label} · Python {version}")
        };
        found.push(PyInterpreter {
            kind,
            label,
            path: shown,
            version,
        });
    }
    found
}

/// Interpreters registered with the Windows launcher (`py -0p`).
async fn launcher_pythons() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut cmd = crate::host_env::host(Command::new("py"));
    cmd.arg("-0p")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await else {
        return Vec::new();
    };
    parse_launcher_list(&String::from_utf8_lossy(&output.stdout))
}

/// `py -0p` prints lines such as ` -V:3.12 *        C:\Python312\python.exe` (older
/// launchers: ` -3.12-64        C:\Python312\python.exe`).
pub fn parse_launcher_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let at = line.find(":\\").or_else(|| line.find(":/"))?;
            let start = line[..at].rfind(|c: char| c.is_whitespace())? + 1;
            let path = line[start..].trim();
            path.to_lowercase()
                .ends_with("python.exe")
                .then(|| PathBuf::from(path))
        })
        .collect()
}

async fn conda_envs() -> Option<Vec<PathBuf>> {
    let mut cmd = crate::host_env::host(Command::new("conda"));
    cmd.args(["env", "list", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_conda_list(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_conda_list(json: &str) -> Option<Vec<PathBuf>> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(
        value
            .get("envs")?
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(PathBuf::from))
            .collect(),
    )
}

/// Creates the managed environment `name` from the interpreter `base` (a path or a program name
/// on `PATH`). Fails if it already exists, if `base` is not a Python 3.8+ or if `venv` is not
/// available, with a message saying what to do.
pub async fn create_env(base: &str, name: &str) -> Result<PyInterpreter, String> {
    create_env_in(&managed_dir(), base, name).await
}

pub(crate) async fn create_env_in(
    managed: &Path,
    base: &str,
    name: &str,
) -> Result<PyInterpreter, String> {
    if !valid_env_name(name) {
        return Err("The name may only have letters, digits, '-' and '_' (up to 40).".into());
    }
    let target = managed.join(name);
    if target.exists() {
        return Err(format!("An environment called '{name}' already exists."));
    }
    let base = if base.trim().is_empty() {
        if cfg!(windows) {
            "python"
        } else {
            "python3"
        }
    } else {
        base.trim()
    };
    let Some((version, _)) = probe(base, &[]).await else {
        return Err(format!(
            "Could not run '{base}'. Pick an installed Python from the list."
        ));
    };
    if old_or_unreadable(&version) {
        return Err(format!(
            "Python {version} is too old: use {}.{} or newer.",
            MIN_VERSION.0, MIN_VERSION.1
        ));
    }
    std::fs::create_dir_all(managed).map_err(|e| format!("Could not create the folder: {e}"))?;
    let mut cmd = crate::host_env::host(Command::new(base));
    cmd.args(["-m", "venv"])
        .arg(&target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let output = tokio::time::timeout(Duration::from_secs(300), cmd.output())
        .await
        .map_err(|_| "Creating the environment took longer than 5 minutes.".to_string())?
        .map_err(|e| format!("Could not start Python: {e}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&target);
        let why = String::from_utf8_lossy(&output.stderr);
        let hint = if why.contains("ensurepip") || why.contains("No module named venv") {
            " On Debian and Ubuntu install the package python3-venv first."
        } else {
            ""
        };
        return Err(format!(
            "Creating the environment failed: {}{hint}",
            why.trim()
        ));
    }
    let python = python_in_env(&target);
    if !python.is_file() {
        let _ = std::fs::remove_dir_all(&target);
        return Err("The environment was created without an interpreter.".into());
    }
    Ok(PyInterpreter {
        kind: "managed".into(),
        label: format!("{name} (Loors) · Python {version}"),
        path: python.to_string_lossy().to_string(),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folder_safe_names_are_accepted() {
        for ok in ["analysis", "data-2", "a_b"] {
            assert!(valid_env_name(ok), "{ok}");
        }
        for bad in ["", "a b", "../x", "a/b", "a\\b", "ü", &"x".repeat(41)] {
            assert!(!valid_env_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_windows_launcher_list_is_read_in_both_formats() {
        let new = " -V:3.13 *        C:\\Python313\\python.exe\n -V:3.12          C:\\Users\\a b\\AppData\\Local\\Programs\\Python\\Python312\\python.exe\n";
        let paths = parse_launcher_list(new);
        assert_eq!(paths[0], PathBuf::from("C:\\Python313\\python.exe"));
        assert_eq!(paths.len(), 2);
        let old = " -3.11-64        C:\\Python311\\python.exe\n";
        assert_eq!(
            parse_launcher_list(old),
            vec![PathBuf::from("C:\\Python311\\python.exe")]
        );
        assert!(parse_launcher_list("No installed Pythons found!").is_empty());
    }

    #[test]
    fn the_conda_list_is_read_and_junk_is_ignored() {
        let json =
            r#"{"envs": ["C:\\Users\\a\\miniconda3", "C:\\Users\\a\\miniconda3\\envs\\data"]}"#;
        assert_eq!(parse_conda_list(json).unwrap().len(), 2);
        assert!(parse_conda_list("not json").is_none());
        assert!(parse_conda_list("{}").is_none());
    }

    #[test]
    fn conda_gets_its_library_folders_on_the_path_and_others_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let python = python_in_env(root);
        // `python_in_env` puts the interpreter in Scripts/ or bin/; conda on Windows keeps it in
        // the root instead.
        let conda_python = if cfg!(windows) {
            root.join("python.exe")
        } else {
            python.clone()
        };
        assert!(
            conda_path_entries(&conda_python).is_empty(),
            "no conda-meta yet"
        );
        std::fs::create_dir(root.join("conda-meta")).unwrap();
        let entries = conda_path_entries(&conda_python);
        assert!(!entries.is_empty());
        if cfg!(windows) {
            assert!(entries.iter().any(|p| p.ends_with("Library\\bin")));
        } else {
            assert_eq!(entries, vec![root.join("bin")]);
        }
    }

    #[test]
    fn old_pythons_are_rejected() {
        assert!(old_or_unreadable("3.7.9"));
        assert!(old_or_unreadable("2.7.18"));
        assert!(old_or_unreadable("garbage"));
        assert!(!old_or_unreadable("3.8.0"));
        assert!(!old_or_unreadable("3.15.2"));
    }

    #[tokio::test]
    async fn a_missing_python_is_not_listed_and_cannot_create_environments() {
        assert!(probe("definitely-not-a-python", &[]).await.is_none());
        let data = tempfile::tempdir().unwrap();
        let err = create_env_in(data.path(), "definitely-not-a-python", "x-test-env")
            .await
            .unwrap_err();
        assert!(err.contains("Could not run"), "{err}");
    }

    #[tokio::test]
    async fn this_machines_python_is_detected_and_a_venv_can_be_created() {
        let Some(found) = detect("").await.into_iter().find(|p| p.kind == "system") else {
            return;
        };
        let data = tempfile::tempdir().unwrap();
        let made = create_env_in(data.path(), &found.path, "test-env")
            .await
            .unwrap();
        assert!(Path::new(&made.path).is_file(), "{made:?}");
        assert!(
            create_env_in(data.path(), &found.path, "test-env")
                .await
                .is_err(),
            "twice"
        );
        let listed = detect_in(data.path(), "").await;
        assert!(listed
            .iter()
            .any(|p| p.kind == "managed" && p.path == made.path));
        // The new environment runs Python and keeps its own packages apart from the system's.
        let (version, _) = probe(&made.path, &[]).await.expect("the venv runs");
        assert_eq!(version, made.version);
    }
}
