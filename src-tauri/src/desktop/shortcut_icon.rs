//! Keeps the icon of the Linux shortcut in step with the app.
//!
//! `install.sh` puts the AppImage in a folder with a `loors.png` next to it and points the
//! .desktop file at that picture. An update replaces only the AppImage, so without this the
//! menu, the panel and the window would keep showing the icon of the first install.

use std::fs;
use std::io::Write;
use std::path::Path;

const ICON: &[u8] = include_bytes!("../../icons/128x128@2x.png");

/// Refreshes the icon of an AppImage install. Does nothing for any other kind of install.
pub(super) fn refresh() {
    let Some(appimage) = std::env::var_os("APPIMAGE").filter(|path| !path.is_empty()) else {
        return;
    };
    let Some(applications) = dirs::data_local_dir().map(|dir| dir.join("applications")) else {
        return;
    };
    match refresh_in(Path::new(&appimage), &applications, ICON) {
        Ok(_) => {}
        Err(err) => log::warn!("Could not refresh the shortcut icon: {err}"),
    }
}

/// True when the icon was out of date and has been replaced.
fn refresh_in(appimage: &Path, applications: &Path, icon: &[u8]) -> std::io::Result<bool> {
    let Some(folder) = appimage.parent() else {
        return Ok(false);
    };
    let picture = folder.join("loors.png");
    let shortcut = applications.join("loors.desktop");
    // Only the picture install.sh wrote: a shortcut the person edited keeps its own icon.
    let Ok(entry) = fs::read_to_string(&shortcut) else {
        return Ok(false);
    };
    let ours = format!("Icon={}", picture.display());
    if !entry.lines().any(|line| line.trim_end() == ours)
        || !fs::symlink_metadata(&picture).is_ok_and(|meta| meta.is_file())
        || fs::read(&picture)? == icon
    {
        return Ok(false);
    }
    let mut staged = tempfile::Builder::new()
        .prefix(".loors-icon-")
        .tempfile_in(folder)?;
    staged.write_all(icon)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    staged.persist(&picture)?;
    // Desktops watch the .desktop files, not the pictures they name: a new date makes them reload.
    fs::File::options()
        .append(true)
        .open(&shortcut)?
        .set_modified(std::time::SystemTime::now())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(icon_line: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("loors.png"), b"old").unwrap();
        let picture = dir.path().join("loors.png");
        let line = icon_line.map_or_else(|| format!("Icon={}", picture.display()), str::to_owned);
        fs::write(
            dir.path().join("loors.desktop"),
            format!("[Desktop Entry]\nName=Loors\n{line}\nTerminal=false\n"),
        )
        .unwrap();
        let appimage = dir.path().join("Loors.AppImage");
        (dir, appimage)
    }

    #[test]
    fn an_old_icon_is_replaced_once() {
        let (dir, appimage) = install(None);
        let before = fs::read_to_string(dir.path().join("loors.desktop")).unwrap();
        assert!(refresh_in(&appimage, dir.path(), b"new").unwrap());
        assert_eq!(fs::read(dir.path().join("loors.png")).unwrap(), b"new");
        assert_eq!(
            fs::read_to_string(dir.path().join("loors.desktop")).unwrap(),
            before
        );
        assert!(!refresh_in(&appimage, dir.path(), b"new").unwrap());
    }

    #[test]
    fn a_shortcut_with_its_own_icon_is_left_alone() {
        let (dir, appimage) = install(Some("Icon=my-icon"));
        assert!(!refresh_in(&appimage, dir.path(), b"new").unwrap());
        assert_eq!(fs::read(dir.path().join("loors.png")).unwrap(), b"old");
    }
}
