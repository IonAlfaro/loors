//! Native libsecret integration. No password is passed to a child process.
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

type Ptr = *mut c_void;
type Text = *const c_char;
#[derive(Clone, Copy)]
#[repr(C)]
struct RawAttribute {
    name: Text,
    kind: c_int,
}

/// Mirror of the C `SecretSchema` (a static, caller-owned schema).
#[repr(C)]
struct RawSchema {
    name: Text,
    flags: c_int,
    attributes: [RawAttribute; 32],
    reserved: [Ptr; 8],
}

unsafe extern "C" fn noop_free(_: Ptr) {}
type Lookup = unsafe extern "C" fn(Ptr, Ptr, *mut Ptr, ...) -> *mut c_char;
type Store = unsafe extern "C" fn(Ptr, Text, Text, Text, Ptr, *mut Ptr, ...) -> c_int;
type Clear = unsafe extern "C" fn(Ptr, Ptr, *mut Ptr, ...) -> c_int;
type New = unsafe extern "C" fn() -> Ptr;
type Free = unsafe extern "C" fn(Ptr);
type PasswordFree = unsafe extern "C" fn(*mut c_char);

fn library() -> Result<&'static Library, String> {
    static LIB: OnceLock<Result<Library, String>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: loading libsecret runs its initialisers, which is acceptable for this trusted
        // system library; it is loaded once and kept for the whole process lifetime.
        unsafe { Library::new("libsecret-1.so.0") }
            .map_err(|_| "Native libsecret library unavailable".into())
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Whether the native libsecret library can be loaded.
pub(crate) fn library_available() -> bool {
    library().is_ok()
}

fn symbol<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    // All signatures match the libsecret/GLib C ABI. Keep the library loaded
    // for the process lifetime, including any outstanding native callbacks.
    // SAFETY: `T` is the exact C signature of the named libsecret/GLib function, and the
    // library stays loaded for the process lifetime, so the returned pointer never dangles.
    unsafe { lib.get::<T>(name) }
        .map(|s| *s)
        .map_err(|_| "Native credential library symbol unavailable".into())
}

#[derive(Clone, Copy)]
pub(crate) enum CredentialScope {
    Session,
    // Preserve the attributes historically shared by cloud and MCP.
    Provider,
}

impl CredentialScope {
    fn attributes(self) -> (&'static [u8], &'static [u8], &'static [u8]) {
        match self {
            Self::Session => (b"purpose\0", b"key-id\0", b"Loors session storage\0"),
            Self::Provider => (
                b"provider-binding\0",
                b"credential-id\0",
                b"Loors cloud provider\0",
            ),
        }
    }
}

pub(crate) fn operate(
    scope: CredentialScope,
    purpose: &str,
    account: &str,
    secret: Option<&str>,
    remove: bool,
) -> Result<String, String> {
    if remove && secret.is_some() {
        return Err("Conflicting native credential operation".into());
    }
    if secret.is_some_and(|value| value.is_empty() || value.len() > 4096) {
        return Err("Invalid native credential size".into());
    }
    let lib = library()?;
    let lookup: Lookup = symbol(lib, b"secret_password_lookup_sync\0")?;
    let store: Store = symbol(lib, b"secret_password_store_sync\0")?;
    let clear: Clear = symbol(lib, b"secret_password_clear_sync\0")?;
    let password_free: PasswordFree = symbol(lib, b"secret_password_free\0")?;
    let error_free: Free = symbol(lib, b"g_error_free\0")?;
    let cancellable_new: New = symbol(lib, b"g_cancellable_new\0")?;
    let cancel: Free = symbol(lib, b"g_cancellable_cancel\0")?;
    let unref: Free = symbol(lib, b"g_object_unref\0")?;
    let purpose = CString::new(purpose).map_err(|_| "Invalid credential purpose")?;
    let account = CString::new(account).map_err(|_| "Invalid credential identifier")?;
    let secret = secret
        .map(CString::new)
        .transpose()
        .map_err(|_| "Invalid credential value")?;
    let null: Text = std::ptr::null();
    let app = c"application".as_ptr();
    let (first, second, label) = scope.attributes();
    let purpose_attr = first.as_ptr().cast::<c_char>();
    let key_id = second.as_ptr().cast::<c_char>();
    let loors = c"loors".as_ptr();
    // DONT_MATCH_NAME (1 << 1) preserves compatibility with secret-tool's existing attributes.
    // The SecretSchema is laid out by hand instead of calling the variadic `secret_schema_new`:
    // recent libsecret builds reject its attribute types when the enum class is not loaded yet,
    // which silently dropped every attribute and made each lookup fail.
    let mut attributes = [RawAttribute {
        name: std::ptr::null(),
        kind: 0,
    }; 32];
    attributes[0].name = app;
    attributes[1].name = purpose_attr;
    attributes[2].name = key_id;
    let raw_schema = RawSchema {
        name: c"dev.loors.studio.session".as_ptr(),
        flags: 2,
        attributes,
        reserved: [std::ptr::null_mut(); 8],
    };
    let schema = Guard(std::ptr::addr_of!(raw_schema) as Ptr, noop_free);
    struct Guard(Ptr, Free);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a non-null GObject or schema reference owned by this guard
            // and `self.1` is its matching unref function; it runs exactly once, on drop.
            unsafe { (self.1)(self.0) };
        }
    }
    // SAFETY: `cancellable_new` takes no arguments and returns a new reference (or null, which
    // is checked next).
    let cancellable = unsafe { cancellable_new() };
    if cancellable.is_null() {
        return Err("Cannot initialize native credential cancellation".into());
    }
    let cancellable = Guard(cancellable, unref);
    let (done, wait) = mpsc::channel::<()>();
    // GCancellable is thread-safe. The watchdog is joined before unref,
    // so the address cannot outlive the GObject.
    let address = cancellable.0 as usize;
    let watchdog = std::thread::Builder::new()
        .name("loors-secret-timeout".into())
        .spawn(move || {
            if matches!(
                wait.recv_timeout(Duration::from_secs(10)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                // SAFETY: `address` is the address of a GCancellable that is still alive: the
                // guard unrefs it only after this thread has been joined, and GCancellable is
                // thread-safe.
                unsafe { cancel(address as Ptr) };
            }
        })
        .map_err(|_| "Cannot start native credential timeout")?;
    let mut error: Ptr = std::ptr::null_mut();
    // SAFETY: every pointer passed is non-null and valid for the call (`schema` and
    // `cancellable` are guarded references, the strings are NUL-terminated and outlive the
    // call), the variadic attribute lists end with NULL, and `error` is a valid out-pointer;
    // `value` is a NUL-terminated string that is read before `password_free` releases it once.
    let result = unsafe {
        if remove {
            let ok = clear(
                schema.0,
                cancellable.0,
                &mut error,
                app,
                loors,
                purpose_attr,
                purpose.as_ptr(),
                key_id,
                account.as_ptr(),
                null,
            );
            if ok != 0 {
                Ok(String::new())
            } else {
                Err("Native credential clear failed")
            }
        } else if let Some(secret) = &secret {
            let ok = store(
                schema.0,
                null,
                label.as_ptr().cast::<c_char>(),
                secret.as_ptr(),
                cancellable.0,
                &mut error,
                app,
                loors,
                purpose_attr,
                purpose.as_ptr(),
                key_id,
                account.as_ptr(),
                null,
            );
            if ok != 0 {
                Ok(String::new())
            } else {
                Err("Native credential store failed")
            }
        } else {
            let value = lookup(
                schema.0,
                cancellable.0,
                &mut error,
                app,
                loors,
                purpose_attr,
                purpose.as_ptr(),
                key_id,
                account.as_ptr(),
                null,
            );
            if value.is_null() {
                Err("Native credential unavailable")
            } else {
                let bytes = CStr::from_ptr(value).to_bytes();
                let result = if bytes.len() <= 4096 {
                    std::str::from_utf8(bytes)
                        .map(str::to_owned)
                        .map_err(|_| "Invalid native credential encoding")
                } else {
                    Err("Native credential exceeds size limit")
                };
                password_free(value);
                result
            }
        }
    };
    let _ = done.send(());
    let _ = watchdog.join();
    if !error.is_null() {
        // SAFETY: `error` is non-null (checked) and was set by libsecret, which requires
        // g_error_free; it is not used afterwards.
        unsafe { error_free(error) };
        return Err("Secret Service rejected or cancelled native credential operation".into());
    }
    result.map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_credential_attributes_are_preserved_and_separated() {
        let session = CredentialScope::Session.attributes();
        let provider = CredentialScope::Provider.attributes();
        assert_eq!(
            (session.0, session.1),
            (&b"purpose\0"[..], &b"key-id\0"[..])
        );
        assert_eq!(
            (provider.0, provider.1),
            (&b"provider-binding\0"[..], &b"credential-id\0"[..])
        );
        assert_ne!(session.0, provider.0);
    }
}
