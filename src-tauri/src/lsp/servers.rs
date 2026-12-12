//! Which language server checks which files, and how to find it.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

pub(super) struct ServerSpec {
    /// Shown to the model next to the diagnostics.
    pub(super) name: &'static str,
    pub(super) extensions: &'static [&'static str],
    /// Programs to try, in order, with their arguments.
    pub(super) commands: &'static [(&'static str, &'static [&'static str])],
    /// Files that mark the project root the server should open.
    pub(super) root_markers: &'static [&'static str],
    pub(super) init_options: fn() -> Value,
}

fn no_options() -> Value {
    Value::Null
}

/// rust-analyzer's own analysis is enough; running `cargo check` on every save would compete
/// with the agent's builds for the target directory.
fn rust_analyzer_options() -> Value {
    json!({ "checkOnSave": false, "cachePriming": { "enable": false } })
}

pub(super) const SERVERS: &[ServerSpec] = &[
    ServerSpec {
        name: "rust-analyzer",
        extensions: &["rs"],
        commands: &[("rust-analyzer", &[])],
        root_markers: &["Cargo.toml"],
        init_options: rust_analyzer_options,
    },
    ServerSpec {
        name: "typescript-language-server",
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        commands: &[("typescript-language-server", &["--stdio"])],
        root_markers: &["tsconfig.json", "jsconfig.json", "package.json"],
        init_options: no_options,
    },
    ServerSpec {
        name: "pyright",
        extensions: &["py", "pyi"],
        commands: &[
            ("basedpyright-langserver", &["--stdio"]),
            ("pyright-langserver", &["--stdio"]),
            ("pylsp", &[]),
        ],
        root_markers: &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ],
        init_options: no_options,
    },
    ServerSpec {
        name: "gopls",
        extensions: &["go"],
        commands: &[("gopls", &[])],
        root_markers: &["go.mod", "go.work"],
        init_options: no_options,
    },
    ServerSpec {
        name: "clangd",
        extensions: &["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx"],
        commands: &[("clangd", &["--background-index=false"])],
        root_markers: &[
            "compile_commands.json",
            "compile_flags.txt",
            ".clangd",
            "CMakeLists.txt",
        ],
        init_options: no_options,
    },
];

pub(super) fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

pub(super) fn spec_for(path: &Path) -> Option<&'static ServerSpec> {
    let ext = extension(path)?;
    SERVERS
        .iter()
        .find(|s| s.extensions.contains(&ext.as_str()))
}

/// The LSP language id of a file the server above accepts.
pub(super) fn language_id(path: &Path) -> &'static str {
    match extension(path).as_deref() {
        Some("rs") => "rust",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("jsx") => "javascriptreact",
        Some("js" | "mjs" | "cjs") => "javascript",
        Some("py" | "pyi") => "python",
        Some("go") => "go",
        Some("c" | "h") => "c",
        _ => "cpp",
    }
}

/// The nearest folder holding one of the markers, from the file up to the workspace;
/// the workspace itself when none does.
pub(super) fn project_root(spec: &ServerSpec, workspace: &Path, file: &Path) -> PathBuf {
    let mut dir = file.parent();
    while let Some(current) = dir {
        if !current.starts_with(workspace) {
            break;
        }
        if spec.root_markers.iter().any(|m| current.join(m).exists()) {
            return current.to_path_buf();
        }
        if current == workspace {
            break;
        }
        dir = current.parent();
    }
    workspace.to_path_buf()
}

/// The first of the spec's programs that exists, looked up in the project's
/// `node_modules/.bin` folders and then on PATH.
pub(super) fn find_command(
    spec: &ServerSpec,
    root: &Path,
    workspace: &Path,
) -> Option<(PathBuf, &'static [&'static str])> {
    let mut dirs: Vec<PathBuf> = vec![
        root.join("node_modules").join(".bin"),
        workspace.join("node_modules").join(".bin"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    for (program, args) in spec.commands {
        for dir in &dirs {
            for suffix in suffixes {
                let candidate = dir.join(format!("{program}{suffix}"));
                if candidate.is_file() {
                    return Some((candidate, args));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_map_to_their_server_and_language() {
        assert_eq!(
            spec_for(Path::new("src/main.rs")).unwrap().name,
            "rust-analyzer"
        );
        assert_eq!(
            spec_for(Path::new("App.TSX")).unwrap().name,
            "typescript-language-server"
        );
        assert_eq!(language_id(Path::new("App.tsx")), "typescriptreact");
        assert_eq!(language_id(Path::new("x.h")), "c");
        assert!(spec_for(Path::new("notes.md")).is_none());
        assert!(spec_for(Path::new("Makefile")).is_none());
    }

    #[test]
    fn the_root_is_the_nearest_marked_folder_inside_the_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let crate_dir = ws.path().join("tools/cli");
        std::fs::create_dir_all(crate_dir.join("src")).unwrap();
        std::fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        let spec = spec_for(Path::new("a.rs")).unwrap();
        let file = crate_dir.join("src/main.rs");
        assert_eq!(project_root(spec, ws.path(), &file), crate_dir);
        let loose = ws.path().join("scratch/x.rs");
        assert_eq!(project_root(spec, ws.path(), &loose), ws.path());
    }
}
