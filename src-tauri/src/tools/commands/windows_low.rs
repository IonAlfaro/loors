//! The command sandbox of Windows. A command runs at low integrity: it reads what the user can
//! read and uses the network, but Windows lets it write, rename or delete only what is marked
//! as low too, which are the project and a folder of Loors for temporary files and caches.
//!
//! `Command` cannot start a process with another token, so `shell_command` asks for the program
//! `PROGRAM`, which does not exist, and the launcher of Loors starts PowerShell with this token.
//! Any other way of starting it fails instead of running without the sandbox.

use std::ffi::{c_void, OsStr};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{LocalFree, ERROR_ACCESS_DENIED, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SDDL_REVISION_1, SE_FILE_OBJECT, TRUSTEE_IS_SID,
    TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetSecurityDescriptorSacl, GetTokenInformation, SecurityImpersonation,
    SetTokenInformation, TokenIntegrityLevel, TokenPrimary, TokenUser, ACL,
    DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, SID_AND_ATTRIBUTES,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Stands for PowerShell at low integrity in the commands that `shell_command` makes.
pub(super) const PROGRAM: &str = "loors-low-integrity-powershell";
/// The low level, for a folder and what is made in it. Nothing below it may write there.
const LOW_LABEL: &str = "S:(ML;OICI;NW;;;LW)";
const LOW_LEVEL: &str = "S-1-16-4096";
/// How long temporary files of commands stay.
const KEEP_TEMPORARY: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 60 * 60);

/// Where Loors keeps the temporary files, the caches and the list of marked projects.
pub(super) fn sandbox_home() -> PathBuf {
    crate::paths::loors_data_dir().join("sandbox")
}

/// Projects are marked with everything in them, so folders that hold more than a project are
/// refused: the whole profile of the user, a disk or the system.
pub(super) fn check_project(root: &Path) -> Result<(), String> {
    let plain = |path: &Path| Some(super::host_shell_directory(&path.canonicalize().ok()?));
    let root = plain(root).ok_or("Invalid workspace")?;
    let known = |name: &str| std::env::var_os(name).and_then(|path| plain(Path::new(&path)));
    let user = [dirs::home_dir(), dirs::config_dir(), dirs::data_local_dir()];
    let holds_user_data = user
        .into_iter()
        .flatten()
        .filter_map(|folder| plain(&folder))
        .any(|folder| folder.starts_with(&root));
    let system = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ];
    let of_the_system = system
        .into_iter()
        .filter_map(known)
        .any(|folder| root.starts_with(&folder) || folder.starts_with(&root));
    if root.parent().is_none() || holds_user_data || of_the_system {
        return Err("The command sandbox needs a project folder of its own, not a disk, your user folder or a folder of the system. Choose one, or turn the sandbox off in Settings".into());
    }
    Ok(())
}

/// The caches of packages usually are in the user's folder, where the command cannot write.
pub(super) fn set_folders(command: &mut tokio::process::Command) {
    let files = sandbox_home().join("files");
    command.env("TEMP", files.join("tmp"));
    command.env("TMP", files.join("tmp"));
    for (name, folder) in [
        ("CARGO_HOME", "cargo"),
        ("npm_config_cache", "npm"),
        ("YARN_CACHE_FOLDER", "yarn"),
        ("npm_config_store_dir", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
        ("GOCACHE", "go-build"),
        ("GOMODCACHE", "go-mod"),
        ("GRADLE_USER_HOME", "gradle"),
        ("NUGET_PACKAGES", "nuget"),
        ("PLAYWRIGHT_BROWSERS_PATH", "playwright"),
    ] {
        command.env(name, files.join("cache").join(folder));
    }
}

/// Marks the folders that a command may write in and makes the token it runs with.
pub(super) fn prepare(root: &Path) -> io::Result<OwnedHandle> {
    use tokio::runtime::{Handle, RuntimeFlavor};
    let ready = || {
        let home = sandbox_home();
        prepare_files(&home)
            .and_then(|()| mark_project(&home, root))
            .map_err(io::Error::other)?;
        low_token()
    };
    // The first time in a big project takes seconds, in which other work has to go on.
    let shared = Handle::try_current()
        .is_ok_and(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread);
    if shared {
        tokio::task::block_in_place(ready)
    } else {
        ready()
    }
}

fn prepare_files(home: &Path) -> Result<(), String> {
    let files = home.join("files");
    let (temporary, cache) = (files.join("tmp"), files.join("cache"));
    std::fs::create_dir_all(&files).map_err(|error| error.to_string())?;
    // Marked before it has anything, so that what is made in it is too.
    if !is_low(&files) {
        mark_low(&files)?;
    }
    for folder in [&temporary, &cache] {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    remove_old(&temporary);
    Ok(())
}

fn remove_old(folder: &Path) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_TEMPORARY));
        if old && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        } else if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Where it is noted that a project is marked, once all of it is: a big one takes a while, and
/// the command may be stopped before.
fn note_of(home: &Path, root: &Path) -> PathBuf {
    use sha2::Digest;
    let path = root.to_string_lossy().to_lowercase();
    let name = hex::encode(&sha2::Sha256::digest(path.as_bytes())[..16]);
    home.join("projects").join(name)
}

fn mark_project(home: &Path, root: &Path) -> Result<(), String> {
    let note = note_of(home, root);
    if note.is_file() && is_low(root) {
        return Ok(());
    }
    mark_low(root)?;
    let folder = note.parent().ok_or("Invalid sandbox folder")?;
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(&note, root.to_string_lossy().as_bytes()))
        .map_err(|error| error.to_string())
}

fn mark_low(folder: &Path) -> Result<(), String> {
    let mut result = set_label(folder, LOW_LABEL);
    let denied = |error: &io::Error| error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
    // Owning a folder is not enough to mark it, but it is to allow oneself to.
    if result.as_ref().is_err_and(denied) && allow_user(folder).is_ok() {
        result = set_label(folder, LOW_LABEL);
    }
    result.map_err(|error| {
        format!("Windows did not let '{}' be marked for the command sandbox ({error}). It needs a folder of yours on an NTFS disk; the sandbox can be turned off in Settings", folder.display())
    })
}

/// Takes the marks away when the sandbox is turned off. What cannot be done now is tried the
/// next time.
pub(super) fn unmark_projects(home: &Path) {
    let notes = std::fs::read_dir(home.join("projects"));
    for note in notes.into_iter().flatten().flatten() {
        let Ok(root) = std::fs::read_to_string(note.path()) else {
            continue;
        };
        let root = Path::new(&root);
        if !root.is_dir() || set_label(root, "S:").is_ok() {
            let _ = std::fs::remove_file(note.path());
        }
    }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Memory that Windows allocated for us with LocalAlloc.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an API that says to free it with LocalFree, and only
        // this value has it.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Sets the integrity label of a folder, and so of all that is in it.
fn set_label(folder: &Path, sddl: &str) -> io::Result<()> {
    let sddl = wide(sddl);
    let mut descriptor = null_mut();
    // SAFETY: `sddl` ends in a null and `descriptor` is a valid out-pointer; the size is not
    // asked for.
    checked(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let _descriptor = Local(descriptor);
    let (mut present, mut defaulted, mut labels) = (0, 0, null_mut::<ACL>());
    // SAFETY: the descriptor was just made by the call above and lives until the end of this
    // function; the others are valid out-pointers.
    checked(unsafe {
        GetSecurityDescriptorSacl(descriptor, &mut present, &mut labels, &mut defaulted)
    })?;
    let folder = wide(folder);
    // SAFETY: the path ends in a null and the list belongs to the live descriptor. Without the
    // flags of owner, group and DACL, their null pointers are not read.
    let status = unsafe {
        SetNamedSecurityInfoW(
            folder.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            labels,
        )
    };
    status_result(status)
}

fn status_result(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn is_low(folder: &Path) -> bool {
    let folder = wide(folder);
    let (mut labels, mut descriptor) = (null_mut::<ACL>(), null_mut());
    // SAFETY: the path ends in a null and both out-pointers are valid; what is not asked for
    // may be null.
    let status = unsafe {
        GetNamedSecurityInfoW(
            folder.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut labels,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }
    let _descriptor = Local(descriptor);
    // Ours is the only thing that marks projects, so having a mark is enough.
    // SAFETY: on success the list is null or points into the live descriptor.
    !labels.is_null() && unsafe { (*labels).AceCount } > 0
}

fn process_token(access: u32) -> io::Result<OwnedHandle> {
    let mut raw: HANDLE = null_mut();
    // SAFETY: the pseudo-handle of this process is always valid and `raw` is a valid
    // out-pointer.
    checked(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut raw) })?;
    // SAFETY: the call succeeded, so `raw` is a handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Gives the user every right over a folder that they own.
fn allow_user(folder: &Path) -> io::Result<()> {
    let token = process_token(TOKEN_QUERY)?;
    let mut buffer = [0usize; 32];
    let mut size = 0;
    // SAFETY: the buffer is aligned and writable, and its size is given; a user SID takes at
    // most 68 bytes besides the structure.
    checked(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut size,
        )
    })?;
    // SAFETY: the call filled the buffer with a TOKEN_USER, whose SID points into it.
    let user = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let folder = wide(folder);
    let (mut old, mut descriptor) = (null_mut::<ACL>(), null_mut());
    // SAFETY: as in `is_low`.
    status_result(unsafe {
        GetNamedSecurityInfoW(
            folder.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _descriptor = Local(descriptor);
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user.cast(),
        },
    };
    let mut new = null_mut::<ACL>();
    // SAFETY: one valid entry, whose SID lives in `buffer`, and the list that belongs to the
    // live descriptor.
    status_result(unsafe { SetEntriesInAclW(1, &entry, old, &mut new) })?;
    let _new = Local(new.cast());
    // SAFETY: the path ends in a null and `new` is a valid list until the end of the function.
    status_result(unsafe {
        SetNamedSecurityInfoW(
            folder.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new,
            null_mut(),
        )
    })
}

/// A copy of the token of Loors, at the low level.
fn low_token() -> io::Result<OwnedHandle> {
    let own = process_token(TOKEN_DUPLICATE | TOKEN_QUERY)?;
    let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let mut raw: HANDLE = null_mut();
    // SAFETY: the token is live, no attributes are given and `raw` is a valid out-pointer.
    checked(unsafe {
        DuplicateTokenEx(
            own.as_raw_handle(),
            access,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut raw,
        )
    })?;
    // SAFETY: the call succeeded, so `raw` is a handle that nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let level = wide(LOW_LEVEL);
    let mut sid = null_mut();
    // SAFETY: the text ends in a null and `sid` is a valid out-pointer.
    checked(unsafe { ConvertStringSidToSidW(level.as_ptr(), &mut sid) })?;
    let _sid = Local(sid);
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: the token was opened for adjusting its defaults, and the label is of the right
    // type and size, with a SID that is still live.
    checked(unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            (&label as *const TOKEN_MANDATORY_LABEL).cast(),
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        )
    })?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(root: &Path, script: &str) -> (i32, String) {
        let mut command = super::super::shell_runner::low_shell_command(root, script).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let ran = runtime.block_on(super::super::bounded_output(&mut command, 60));
        let ran = ran.unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        (ran.status.code().unwrap(), said)
    }

    fn folders() -> (tempfile::TempDir, tempfile::TempDir) {
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    #[test]
    fn a_command_changes_its_project_and_nothing_else() {
        let (project, outside) = folders();
        let (root, other) = (project.path(), outside.path());
        std::fs::create_dir(root.join("sub")).unwrap();
        for file in [root.join("sub/old.txt"), other.join("kept.txt")] {
            std::fs::write(file, "before").unwrap();
        }
        let own = "Set-Content new.txt 'a \"quoted\" \\ word\\'; Remove-Item sub/old.txt; \
            cmd /c 'echo x > nul'; [IO.Path]::GetTempFileName() | Set-Content temp.txt; \
            $env:CARGO_HOME | Set-Content cache.txt; Write-Output 'said ñ'; exit 7";
        let (code, said) = shell(root, own);
        assert_eq!((code, said.trim()), (7, "said ñ"));
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("new.txt").trim(), "a \"quoted\" \\ word\\");
        assert!(!root.join("sub/old.txt").exists());
        for name in ["temp.txt", "cache.txt"] {
            // Cache directories may not have been created yet.
            let actual = PathBuf::from(read(name).trim());
            let existing = actual.ancestors().find(|path| path.exists()).unwrap();
            let actual = existing
                .canonicalize()
                .unwrap()
                .join(actual.strip_prefix(existing).unwrap());
            let expected = sandbox_home().canonicalize().unwrap();
            assert!(
                actual.starts_with(&expected),
                "{name}: {} outside {}",
                actual.display(),
                expected.display()
            );
        }

        // Each of them fails, and reading works.
        let file = other.join("kept.txt").display().to_string();
        let folder = other.display().to_string();
        for attempt in [
            format!("Set-Content '{file}' after"),
            format!("Remove-Item '{file}' -Force"),
            format!("Remove-Item '{folder}' -Recurse -Force"),
            format!("Rename-Item '{file}' other.txt"),
            format!("Set-Content '{folder}\\new.txt' after"),
            "New-Item 'HKCU:\\Software\\LoorsSandboxTest'".to_owned(),
        ] {
            assert_ne!(shell(root, &attempt).0, 0, "{attempt}");
        }
        let reading = format!("if ((Get-Content '{file}') -ne 'before') {{ exit 9 }}");
        assert_eq!(shell(root, &reading).0, 0);
        assert_eq!(std::fs::read_dir(other).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before");
    }

    #[test]
    fn a_background_command_is_in_the_sandbox_too() {
        let (project, outside) = folders();
        let file = outside.path().join("new.txt");
        let script = format!(
            "Set-Content own.txt 1; Set-Content '{}' 1; exit 5",
            file.display()
        );
        let command = super::super::shell_runner::low_shell_command(project.path(), &script);
        let mut task = super::super::NativeBackgroundShell::start(&command.unwrap()).unwrap();
        let started = std::time::Instant::now();
        let code = loop {
            if let (.., Some(code)) = task.poll().unwrap() {
                break code;
            }
            assert!(started.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(code, 5);
        assert!(project.path().join("own.txt").is_file());
        assert!(!file.exists());
    }

    #[test]
    fn what_a_command_leaves_running_ends_with_it() {
        let (project, _) = folders();
        let later = "Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile', \
            '-Command', 'Set-Content started.txt 1; Start-Sleep 3; Set-Content late.txt 1'; \
            while (-not (Test-Path started.txt)) { Start-Sleep -Milliseconds 50 }";
        assert_eq!(shell(project.path(), later).0, 0);
        std::thread::sleep(std::time::Duration::from_secs(4));
        assert!(!project.path().join("late.txt").exists());
    }

    #[test]
    fn turning_the_sandbox_off_takes_the_marks_away() {
        let (home, project) = folders();
        let inside = project.path().join("sub");
        std::fs::create_dir(&inside).unwrap();
        mark_project(home.path(), project.path()).unwrap();
        assert!(is_low(project.path()) && is_low(&inside));
        assert!(note_of(home.path(), project.path()).is_file());
        unmark_projects(home.path());
        assert!(!is_low(project.path()) && !is_low(&inside));
        assert!(!note_of(home.path(), project.path()).exists());
    }

    #[test]
    fn a_folder_that_the_user_only_owns_can_be_marked() {
        let (home, project) = folders();
        let folder = project.path().display().to_string();
        // As a folder made in the root of a disk: only the right to modify it is inherited.
        let limited = std::process::Command::new("icacls")
            .args([&folder, "/inheritance:r", "/grant", "*S-1-5-11:(OI)(CI)M"])
            .output()
            .unwrap();
        assert!(limited.status.success());
        // An elevated runner can set the label directly. Both paths must work.
        let _ = set_label(project.path(), LOW_LABEL);
        mark_project(home.path(), project.path()).unwrap();
        assert!(is_low(project.path()));
        assert_eq!(shell(project.path(), "Set-Content a.txt 1").0, 0);
    }

    #[test]
    fn folders_that_are_not_a_project_are_refused() {
        let project = tempfile::tempdir().unwrap();
        assert!(check_project(project.path()).is_ok());
        let home = dirs::home_dir().unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        for folder in [
            home.as_path(),
            home.parent().unwrap(),
            Path::new("C:\\"),
            &system.join("System32"),
            &dirs::config_dir().unwrap(),
        ] {
            assert!(check_project(folder).is_err(), "{}", folder.display());
        }
    }
}
