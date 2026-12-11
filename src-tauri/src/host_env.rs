#![cfg_attr(not(target_os = "linux"), allow(dead_code))]
//! Environment for programs of the host system (zenity, xdg-open…).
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

fn overrides() -> Vec<(String, Option<String>)> {
    let appdir = std::env::var("APPDIR").ok();
    overrides_for(std::env::vars(), appdir.as_deref())
}

/// Prepares a `std` command that runs a program of the host system.
pub(crate) fn host_std(cmd: &mut std::process::Command) -> &mut std::process::Command {
    for (key, value) in overrides() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    cmd
}

/// Prepares a `tokio` command that runs a program of the host system.
pub(crate) fn host_tokio(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    for (key, value) in overrides() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    cmd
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
