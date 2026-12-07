use super::*;

pub(in crate::tools::commands) fn cleanup_idle_profiles() -> io::Result<usize> {
    profile_lease::cleanup()
}

pub(in crate::tools::commands) struct Profile {
    pub(super) name: Vec<u16>,
    pub(super) sid: PSID,
    pub(super) cleanup_safe: bool,
    pub(super) lease: profile_lease::Lease,
}

pub(in crate::tools::commands) fn read_native_wide(
    ptr: *const u16,
) -> io::Result<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    if ptr.is_null() {
        return Err(io::Error::other("Missing native string"));
    }
    // Windows owns this NUL-terminated allocation until the caller frees it.
    let mut len = 0;
    while len < 32767 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 32767 {
        return Err(io::Error::other("Oversized native string"));
    }
    Ok(std::ffi::OsString::from_wide(unsafe {
        std::slice::from_raw_parts(ptr, len)
    }))
}

impl Profile {
    pub(in crate::tools::commands) fn create() -> io::Result<Self> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Cannot generate AppContainer identity"))?;
        let nonce = hex::encode(nonce);
        let name: Vec<u16> = format!("Loors.Sandbox.{nonce}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // The marker starts uncertain, including through profile creation.
        let mut lease = profile_lease::Lease::create(&nonce)?;
        let display: Vec<u16> = "Loors isolated process"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sid: PSID = null_mut();
        // No network or other optional capabilities are granted.
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                display.as_ptr(),
                display.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 {
            // No ownership of a pre-existing profile is assumed.
            let _ = lease.remove();
            return Err(io::Error::other(format!(
                "AppContainer profile creation failed (HRESULT {hr:#x})"
            )));
        }
        if sid.is_null() {
            if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                let _ = lease.remove();
            }
            return Err(io::Error::other("AppContainer profile returned no SID"));
        }
        if let Err(error) = lease.mark(true) {
            unsafe {
                FreeSid(sid);
            }
            if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                let _ = lease.remove();
            }
            return Err(error);
        }
        Ok(Self {
            name,
            sid,
            cleanup_safe: true,
            lease,
        })
    }

    // Use the OS-provisioned AppContainer data directory and inherited
    // access control instead of granting access to the real project.
    pub(in crate::tools::commands) fn private_workspace(&self) -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        let mut sid_text = null_mut();
        if unsafe { ConvertSidToStringSidW(self.sid, &mut sid_text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = read_native_wide(sid_text);
        unsafe {
            LocalFree(sid_text.cast());
        }
        let sid: Vec<u16> = sid?.encode_wide().chain(Some(0)).collect();
        let mut raw_path = null_mut();
        let hr = unsafe { GetAppContainerFolderPath(sid.as_ptr(), &mut raw_path) };
        if hr < 0 || raw_path.is_null() {
            if !raw_path.is_null() {
                unsafe {
                    CoTaskMemFree(raw_path.cast());
                }
            }
            return Err(io::Error::other(
                "Cannot locate AppContainer data directory",
            ));
        }
        let path = read_native_wide(raw_path);
        unsafe {
            CoTaskMemFree(raw_path.cast());
        }
        let path = std::path::PathBuf::from(path?);
        let meta = std::fs::symlink_metadata(&path)?;
        if !path.is_absolute() || !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Invalid AppContainer data directory"));
        }
        // Fresh directory, no reuse, no ACL changes to external files.
        let workspace = path.join("loors-workspace");
        std::fs::create_dir(&workspace)?;
        Ok(workspace)
    }

    pub(in crate::tools::commands) fn attributes<'a>(
        &'a self,
        stdio: &'a ChildStdio,
        job: &'a super::super::WindowsJob,
    ) -> io::Result<Attributes<'a>> {
        Attributes::new(Some(self), stdio, job)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // The eventual launcher must terminate and reap all contained
        // processes before dropping the profile.
        unsafe {
            FreeSid(self.sid);
            if !self.cleanup_safe {
                eprintln!("Loors: AppContainer profile retained because process termination was not verified");
            } else {
                // Persist verified inactivity before attempting deletion.
                // If deletion fails, startup can retry while holding the lease.
                let _ = self.lease.mark(true);
                let hr = DeleteAppContainerProfile(self.name.as_ptr());
                if hr >= 0 || hr as u32 == 0x80070490 {
                    let _ = self.lease.remove();
                } else {
                    eprintln!("Loors: AppContainer profile cleanup failed");
                }
            }
        }
    }
}
