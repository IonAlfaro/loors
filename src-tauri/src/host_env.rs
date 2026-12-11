#![cfg_attr(not(target_os = "linux"), allow(dead_code))]
//! Environment for programs of the host system (shells, git, python, browsers,
//! zenity, xdg-open…) when Loors runs as an AppImage.
//!
//! An AppImage points `LD_LIBRARY_PATH`, `GTK_PATH`, `XDG_DATA_DIRS` and
//! friends at the libraries bundled inside its mount. A host program that
//! inherits them loads those older libraries next to its own and crashes
//! (zenity: "undefined symbol: g_once_init_leave_pointer"). Before spawning
//! one, every entry under an AppImage mount is taken back out: the current
//! one, and any `.mount_*` left over from the AppImage that launched this one
//! (an older Loors relaunching itself after an update passes its own on).

/// The changes to make to a child's environment: `Some(value)` sets the
/// variable, `None` removes it. Empty outside an AppImage.
fn overrides_for(
    vars: impl IntoIterator<Item = (String, String)>,
    appdir: Option<&str>,
) -> Vec<(String, Option<String>)> {
    let Some(appdir) = appdir
        .map(|d| d.trim_end_matches('/'))
        .filter(|d| !d.is_empty())
    else {
        return Vec::new();
    };
    let bundled = |entry: &str| {
        entry == appdir
            || entry.starts_with(&format!("{appdir}/"))
            || entry.split('/').any(|part| part.starts_with(".mount_"))
    };
    let mut out = Vec::new();
    for (key, value) in vars {
        if key == "APPDIR" || key == "APPIMAGE" || key == "ARGV0" || key == "OWD" {
            out.push((key, None));
            continue;
        }
        if !value.split(':').any(bundled) {
            continue;
        }
        let kept: Vec<&str> = value
            .split(':')
            .filter(|entry| !entry.is_empty() && !bundled(entry))
            .collect();
        out.push((key, (!kept.is_empty()).then(|| kept.join(":"))));
    }
    // Set by the AppImage runtime without pointing into the mount.
    out.push(("PYTHONDONTWRITEBYTECODE".into(), None));
    out
}

/// Computed once: the AppImage variables do not change while Loors runs.
fn overrides() -> &'static [(String, Option<String>)] {
    static OVERRIDES: std::sync::OnceLock<Vec<(String, Option<String>)>> =
        std::sync::OnceLock::new();
    OVERRIDES.get_or_init(|| {
        // `std::env::vars` panics on a variable that is not UTF-8; such a
        // variable is left alone.
        let vars = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
        let appdir = std::env::var("APPDIR").ok();
        overrides_for(vars, appdir.as_deref())
    })
}

fn appdir() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDIR")
        .filter(|d| !d.is_empty())
        .map(std::path::PathBuf::from)
}

/// A command of either kind (`std` or `tokio`).
pub(crate) trait HostCommand {
    fn program(&self) -> &std::ffi::OsStr;
    fn set_env(&mut self, key: &str, value: Option<&str>);
}

impl HostCommand for std::process::Command {
    fn program(&self) -> &std::ffi::OsStr {
        self.get_program()
    }
    fn set_env(&mut self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => self.env(key, v),
            None => self.env_remove(key),
        };
    }
}

impl HostCommand for tokio::process::Command {
    fn program(&self) -> &std::ffi::OsStr {
        self.as_std().get_program()
    }
    fn set_env(&mut self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => self.env(key, v),
            None => self.env_remove(key),
        };
    }
}

/// Every command Loors spawns goes through here. A program of the host system
/// (shell, git, python, docker, a browser, llama.cpp, zenity…) gets an
/// environment without the AppImage's bundled paths; a program inside the
/// AppImage keeps them, as it needs its bundled libraries. Outside an AppImage
/// nothing changes. Variables the caller sets afterwards still win.
pub(crate) fn host<C: HostCommand>(mut cmd: C) -> C {
    if let Some(appdir) = appdir() {
        if std::path::Path::new(cmd.program()).starts_with(&appdir) {
            return cmd;
        }
    }
    for (key, value) in overrides() {
        cmd.set_env(key, value.as_deref());
    }
    cmd
}

/// `std::env::var_os` as a host program should see it, for code that copies
/// variables into a cleared environment.
pub(crate) fn var_os(key: &str) -> Option<std::ffi::OsString> {
    match overrides().iter().find(|(k, _)| k == key) {
        Some((_, value)) => value.as_ref().map(std::ffi::OsString::from),
        None => std::env::var_os(key),
    }
}

/// `std::env::var` as a host program should see it.
pub(crate) fn var(key: &str) -> Result<String, std::env::VarError> {
    var_os(key)
        .ok_or(std::env::VarError::NotPresent)?
        .into_string()
        .map_err(std::env::VarError::NotUnicode)
}

/// A zenity run that ended with neither a choice nor a cancel (exit 1) failed:
/// its stderr says why. `None` means the output can be read as usual.
pub(crate) fn zenity_failure(output: &std::process::Output) -> Option<String> {
    if output.status.success() || output.status.code() == Some(1) {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Some(if stderr.is_empty() {
        format!("The file picker (zenity) failed: {}", output.status)
    } else {
        format!("The file picker (zenity) failed: {stderr}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn nothing_changes_outside_an_appimage() {
        assert!(overrides_for(v(&[("LD_LIBRARY_PATH", "/usr/lib")]), None).is_empty());
    }

    #[test]
    fn bundled_entries_are_dropped_and_host_entries_kept() {
        let got = overrides_for(
            v(&[
                (
                    "LD_LIBRARY_PATH",
                    "/tmp/.mount_X/usr/lib/:/tmp/.mount_X/lib/:",
                ),
                ("XDG_DATA_DIRS", "/tmp/.mount_X/usr/share/:/usr/share:"),
                ("GTK_PATH", "/tmp/.mount_X//usr/lib/gtk-3.0"),
                ("HOME", "/home/me"),
                ("APPDIR", "/tmp/.mount_X"),
            ]),
            Some("/tmp/.mount_X"),
        );
        assert!(got.contains(&("LD_LIBRARY_PATH".into(), None)));
        assert!(got.contains(&("XDG_DATA_DIRS".into(), Some("/usr/share".into()))));
        assert!(got.contains(&("GTK_PATH".into(), None)));
        assert!(got.contains(&("APPDIR".into(), None)));
        assert!(!got.iter().any(|(k, _)| k == "HOME"));
    }

    /// Run with a fake AppImage environment, e.g.
    /// `APPDIR=/tmp/.mount_Fake LD_LIBRARY_PATH=/tmp/.mount_Fake/usr/lib:/tmp/.mount_Old/lib
    /// PATH=/tmp/.mount_Fake/usr/bin:$PATH cargo test host_env -- --ignored`.
    #[test]
    #[ignore = "needs a fake AppImage environment"]
    #[cfg(unix)]
    fn a_host_program_sees_no_appimage_paths() {
        assert!(
            std::env::var_os("APPDIR").is_some(),
            "set APPDIR to run this"
        );
        let out = host(std::process::Command::new("sh"))
            .args([
                "-c",
                "printf '%s|%s|%s' \"$LD_LIBRARY_PATH\" \"$PATH\" \"$APPDIR\"",
            ])
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&out.stdout);
        assert!(!seen.contains(".mount_"), "{seen}");
        assert!(!var("PATH").unwrap().contains(".mount_"));
    }

    #[test]
    fn entries_of_an_older_mount_are_dropped_too() {
        let got = overrides_for(
            v(&[
                (
                    "LD_LIBRARY_PATH",
                    "/tmp/.mount_New/usr/lib/:/tmp/.mount_Old/usr/lib/:/opt/lib",
                ),
                ("XDG_DATA_DIRS", "/usr/share:/tmp/.mount_Old/usr/share"),
            ]),
            Some("/tmp/.mount_New"),
        );
        assert!(got.contains(&("LD_LIBRARY_PATH".into(), Some("/opt/lib".into()))));
        assert!(got.contains(&("XDG_DATA_DIRS".into(), Some("/usr/share".into()))));
    }

    #[test]
    fn a_sibling_directory_with_the_same_prefix_is_kept() {
        let got = overrides_for(
            v(&[("PATH", "/opt/loors/usr/bin:/opt/loors-other/bin:/usr/bin")]),
            Some("/opt/loors"),
        );
        assert!(got.contains(&("PATH".into(), Some("/opt/loors-other/bin:/usr/bin".into()))));
    }
}
