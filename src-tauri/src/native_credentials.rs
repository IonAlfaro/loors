//! Shared binary credential operations. Callers own namespaces and policy.
//! Absence is distinct from failure; no plaintext fallback is permitted.
#[cfg(target_os = "macos")]
pub(crate) mod macos {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    pub(crate) fn read(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(service, account) {
            Ok(bytes) if !bytes.is_empty() && bytes.len() <= 4096 => Ok(Some(bytes)),
            Ok(_) => Err("Invalid Keychain credential size".into()),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(_) => Err("macOS Keychain credential unavailable".into()),
        }
    }

    pub(crate) fn write(service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() || bytes.len() > 4096 {
            return Err("Invalid Keychain credential size".into());
        }
        set_generic_password(service, account, bytes)
            .map_err(|_| "macOS Keychain rejected credential storage".into())
    }

    pub(crate) fn remove(service: &str, account: &str) -> Result<(), String> {
        match delete_generic_password(service, account) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == -25300 => Ok(()),
            Err(_) => Err("macOS credential removal failed".into()),
        }
    }
}

#[cfg(windows)]
pub(crate) mod windows {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn wide(target: &str) -> Result<Vec<u16>, String> {
        if target.is_empty() || target.contains('\0') || target.encode_utf16().count() > 256 {
            return Err("Invalid Windows credential target".into());
        }
        Ok(target.encode_utf16().chain(Some(0)).collect())
    }

    /// The store fails now and then while several sessions use it at once: a read is refused, or
    /// a write that was accepted is lost. Another try a moment later works.
    const ATTEMPTS: u32 = 7;

    fn wait_before_retry(attempt: u32) {
        std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
    }

    /// Loors itself uses the store one operation at a time.
    static STORE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn store() -> std::sync::MutexGuard<'static, ()> {
        STORE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn read(target: &str) -> Result<Option<Vec<u8>>, String> {
        let _store = store();
        let mut result = read_once(target);
        for attempt in 1..ATTEMPTS {
            if result.is_ok() {
                break;
            }
            wait_before_retry(attempt);
            result = read_once(target);
        }
        result
    }

    /// Writes and reads back until the store really holds the bytes.
    pub(crate) fn write_and_confirm(target: &str, bytes: &[u8]) -> Result<(), String> {
        let _store = store();
        let mut failure = String::new();
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                wait_before_retry(attempt);
            }
            match write_once(target, bytes).and_then(|()| read_once(target)) {
                Ok(Some(stored)) if stored == bytes => return Ok(()),
                Ok(_) => failure = "Windows Credential Manager lost what was stored".into(),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    fn read_once(target: &str) -> Result<Option<Vec<u8>>, String> {
        let target = wide(target)?;
        let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is a NUL-terminated UTF-16 string that outlives the call and `raw`
        // is a valid out-pointer; on success the API hands back a CREDENTIALW that is freed by
        // the guard below.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } == 0 {
            // SAFETY: GetLastError only reads the calling thread's last-error value and is
            // called immediately after the failing call.
            return if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err("Windows Credential Manager credential unavailable".into())
            };
        }
        if raw.is_null() {
            return Err("Invalid native credential".into());
        }
        struct Guard(*mut CREDENTIALW);
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: the guard owns `self.0`, a non-null buffer returned by CredReadW,
                // which must be released with CredFree; it is freed exactly once, on drop.
                unsafe { CredFree(self.0.cast()) };
            }
        }
        let guard = Guard(raw);
        // SAFETY: `guard.0` is non-null (checked above) and points to a CREDENTIALW that stays
        // valid until the guard drops, which is after the last use of `credential`.
        let credential = unsafe { &*guard.0 };
        let len = credential.CredentialBlobSize as usize;
        if credential.Type != CRED_TYPE_GENERIC
            || len == 0
            || len > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
            || credential.CredentialBlob.is_null()
        {
            return Err("Invalid native credential blob".into());
        }
        // SAFETY: `CredentialBlob` is non-null (checked above) and the API guarantees it points
        // to `CredentialBlobSize` bytes; `len` equals that size and is bounded, and the bytes
        // are copied before the guard frees the buffer.
        let bytes = unsafe { std::slice::from_raw_parts(credential.CredentialBlob, len) }.to_vec();
        Ok(Some(bytes))
    }

    pub(crate) fn write(target: &str, bytes: &[u8]) -> Result<(), String> {
        let _store = store();
        write_once(target, bytes)
    }

    fn write_once(target: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() || bytes.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err("Credential exceeds Windows Credential Manager limits".into());
        }
        let mut target = wide(target)?;
        let mut username: Vec<u16> = "Loors".encode_utf16().chain(Some(0)).collect();
        let mut blob = bytes.to_vec();
        // SAFETY: CREDENTIALW is a plain C struct of integers and pointers for which the
        // all-zero bit pattern is valid.
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = username.as_mut_ptr();
        credential.CredentialBlobSize = blob.len() as u32;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        // SAFETY: `credential` is fully initialised; its target, user name and blob pointers
        // refer to `target`, `username` and `blob`, which all outlive the call, and the blob
        // size matches `blob`.
        let ok = unsafe { CredWriteW(&credential, 0) };
        let error = if ok == 0 {
            // SAFETY: GetLastError only reads the calling thread's last-error value and is
            // called immediately after the failing call.
            Some(unsafe { GetLastError() })
        } else {
            None
        };
        for byte in &mut blob {
            // SAFETY: `byte` is a valid, exclusive reference into `blob`; the volatile write
            // keeps the compiler from optimising the zeroing away.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        if let Some(code) = error {
            let detail = std::io::Error::from_raw_os_error(code as i32);
            return Err(format!(
                "Windows Credential Manager rejected credential storage: {detail}"
            ));
        }
        Ok(())
    }

    /// Targets of every generic credential whose name starts with `prefix`.
    pub(crate) fn list_targets(prefix: &str) -> Result<Vec<String>, String> {
        let filter = wide(&format!("{prefix}*"))?;
        let mut count: u32 = 0;
        let mut items: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `filter` is a NUL-terminated UTF-16 string that outlives the call, and
        // `count` and `items` are valid out-pointers; the returned array is freed by the guard
        // below.
        if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut items) } == 0 {
            // SAFETY: GetLastError only reads the calling thread's last-error value and is
            // called immediately after the failing call.
            return if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                Ok(Vec::new())
            } else {
                Err("Windows Credential Manager enumeration failed".into())
            };
        }
        struct Guard(*mut *mut CREDENTIALW);
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: the guard owns `self.0`, the array returned by CredEnumerateW, which
                // must be released with CredFree; it is freed exactly once, on drop.
                unsafe { CredFree(self.0.cast()) };
            }
        }
        let guard = Guard(items);
        let mut targets = Vec::with_capacity(count as usize);
        for index in 0..count as usize {
            // SAFETY: `index` is below the `count` entries the API returned, so
            // `guard.0.add(index)` is in bounds and each entry is a valid CREDENTIALW pointer
            // that lives until the guard drops.
            let credential = unsafe { &**guard.0.add(index) };
            if credential.Type != CRED_TYPE_GENERIC || credential.TargetName.is_null() {
                continue;
            }
            let mut len = 0;
            // SAFETY: `TargetName` is non-null (checked above) and NUL-terminated, so reading
            // up to the terminator stays within its allocation.
            while unsafe { *credential.TargetName.add(len) } != 0 {
                len += 1;
            }
            // SAFETY: `TargetName` is non-null and `len` is the length found by scanning to its
            // NUL terminator, so the slice covers valid, initialised UTF-16 units.
            let name = unsafe { std::slice::from_raw_parts(credential.TargetName, len) };
            targets.push(String::from_utf16_lossy(name));
        }
        Ok(targets)
    }

    pub(crate) fn remove(target: &str) -> Result<(), String> {
        let _store = store();
        let target = wide(target)?;
        // SAFETY: `target` is a NUL-terminated UTF-16 string that outlives the call.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0
            // SAFETY: GetLastError only reads the calling thread's last-error value and is
            // called immediately after the failing call.
            || unsafe { GetLastError() } == ERROR_NOT_FOUND
        {
            Ok(())
        } else {
            Err("Windows credential removal failed".into())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::windows;

    #[test]
    fn enumeration_finds_a_credential_by_prefix_and_is_empty_otherwise() {
        let target = format!("Loors/test-enum/{}/item", std::process::id());
        windows::write(&target, b"x").unwrap();
        let found =
            windows::list_targets(&format!("Loors/test-enum/{}/", std::process::id())).unwrap();
        windows::remove(&target).unwrap();
        assert_eq!(found, [target]);
        assert!(windows::list_targets("Loors/test-enum-none/")
            .unwrap()
            .is_empty());
    }
}
