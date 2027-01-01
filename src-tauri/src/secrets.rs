//! Secrets kept in the operating system credential store: named secrets that workflow settings
//! refer to as `${secret:name}`, and the refresh tokens of OAuth connections.
//!
//! A server without one can keep them in an encrypted file (`vault`). There is no plaintext
//! fallback. `secrets.json` lists the names only, and nothing returns a
//! value to the interface.

use std::path::PathBuf;
use std::sync::Mutex;

mod vault;

/// The system credential store.
mod os {
    #[cfg(all(not(test), windows))]
    fn target(key: &str) -> String {
        format!("loors-connection:{key}")
    }
    #[cfg(all(not(test), windows))]
    pub(super) fn write(key: &str, value: &str) -> bool {
        crate::native_credentials::windows::write(&target(key), value.as_bytes()).is_ok()
    }
    #[cfg(all(not(test), windows))]
    pub(super) fn read(key: &str) -> Option<String> {
        crate::native_credentials::windows::read(&target(key))
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
    }
    #[cfg(all(not(test), windows))]
    pub(super) fn remove(key: &str) -> Result<(), String> {
        crate::native_credentials::windows::remove(&target(key))
    }

    #[cfg(all(not(test), target_os = "macos"))]
    pub(super) fn write(key: &str, value: &str) -> bool {
        crate::native_credentials::macos::write("loors-connections", key, value.as_bytes()).is_ok()
    }
    #[cfg(all(not(test), target_os = "macos"))]
    pub(super) fn read(key: &str) -> Option<String> {
        crate::native_credentials::macos::read("loors-connections", key)
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
    }
    #[cfg(all(not(test), target_os = "macos"))]
    pub(super) fn remove(key: &str) -> Result<(), String> {
        crate::native_credentials::macos::remove("loors-connections", key)
    }

    #[cfg(all(not(test), target_os = "linux"))]
    fn secret_service(key: &str, value: Option<&str>, remove: bool) -> Result<String, String> {
        crate::linux_secret::operate(
            crate::linux_secret::CredentialScope::Provider,
            "loors-connection",
            key,
            value,
            remove,
        )
    }
    #[cfg(all(not(test), target_os = "linux"))]
    pub(super) fn write(key: &str, value: &str) -> bool {
        secret_service(key, Some(value), false).is_ok()
    }
    #[cfg(all(not(test), target_os = "linux"))]
    pub(super) fn read(key: &str) -> Option<String> {
        secret_service(key, None, false)
            .ok()
            .filter(|v| !v.is_empty())
    }
    #[cfg(all(not(test), target_os = "linux"))]
    pub(super) fn remove(key: &str) -> Result<(), String> {
        secret_service(key, None, true).map(|_| ())
    }

    /// Tests keep values in memory and never touch the machine's credential store.
    #[cfg(any(test, not(any(windows, target_os = "macos", target_os = "linux"))))]
    static MEMORY: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
    #[cfg(any(test, not(any(windows, target_os = "macos", target_os = "linux"))))]
    pub(super) fn write(key: &str, value: &str) -> bool {
        let _ = remove(key);
        MEMORY
            .lock()
            .map(|mut m| m.push((key.into(), value.into())))
            .is_ok()
    }
    #[cfg(any(test, not(any(windows, target_os = "macos", target_os = "linux"))))]
    pub(super) fn read(key: &str) -> Option<String> {
        let memory = MEMORY.lock().ok()?;
        memory
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
    #[cfg(any(test, not(any(windows, target_os = "macos", target_os = "linux"))))]
    pub(super) fn remove(key: &str) -> Result<(), String> {
        let mut memory = MEMORY.lock().map_err(|e| e.to_string())?;
        memory.retain(|(k, _)| k != key);
        Ok(())
    }
}

/// The values themselves. Keys are a connection id or `secret:<name>`. A server with a key
/// file keeps them in the encrypted vault; everything else uses the system credential store.
pub(crate) mod store {
    use super::{os, vault};

    pub fn write(key: &str, value: &str) -> bool {
        match vault::configured() {
            Some(found) => found
                .and_then(|v| v.write(key, value))
                .map_err(|e| log::warn!("{e}"))
                .is_ok(),
            None => os::write(key, value),
        }
    }

    pub fn read(key: &str) -> Option<String> {
        match vault::configured() {
            Some(found) => found.map_err(|e| log::warn!("{e}")).ok()?.read(key),
            None => os::read(key),
        }
    }

    /// Fails when the value may still be there. One that was never stored counts as removed.
    pub fn remove(key: &str) -> Result<(), String> {
        match vault::configured() {
            Some(found) => found.and_then(|v| v.remove(key)),
            None => os::remove(key),
        }
    }

    /// [`remove`] for a token whose owner is being deleted, which may never have had one: a
    /// machine without a credential store must still be able to delete the owner.
    pub fn discard(key: &str) -> Result<(), String> {
        match remove(key) {
            Err(e) if read(key).is_some() => Err(e),
            _ => Ok(()),
        }
    }
}

pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 60
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The value of the named secret, or `None` when it is not set on this machine.
pub(crate) fn get(name: &str) -> Option<String> {
    is_name(name)
        .then(|| store::read(&format!("secret:{name}")))
        .flatten()
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOORS_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("loors")
        })
}

fn names_path() -> PathBuf {
    data_dir().join("secrets.json")
}

static NAMES_LOCK: Mutex<()> = Mutex::new(());

pub fn list() -> Vec<String> {
    std::fs::read_to_string(names_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_names(names: &[String]) -> Result<(), String> {
    let path = names_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::safe_write::keep_if_damaged::<Vec<String>>(&path, u64::MAX)
        .map_err(|e| e.to_string())?;
    let raw = serde_json::to_vec_pretty(names).map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&path, &raw).map_err(|e| e.to_string())
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    set_with_policy(name, value, true)
}

pub fn create(name: &str, value: &str) -> Result<(), String> {
    set_with_policy(name, value, false)
}

fn set_with_policy(name: &str, value: &str, overwrite: bool) -> Result<(), String> {
    if !is_name(name) {
        return Err("A secret name is 1-60 letters, digits, '-' or '_'".into());
    }
    if value.is_empty() || value.len() > 4096 {
        return Err("A secret needs a value of at most 4096 bytes".into());
    }
    let _guard = NAMES_LOCK.lock().map_err(|_| "secrets lock unavailable")?;
    let mut names = list();
    if !overwrite && (names.iter().any(|n| n == name) || get(name).is_some()) {
        return Err("A secret with this name already exists".into());
    }
    if !store::write(&format!("secret:{name}"), value) {
        return Err("The secret could not be stored. A server without a system credential store needs LOORS_SECRET_KEY_FILE".into());
    }
    if !names.iter().any(|n| n == name) {
        names.push(name.to_string());
        names.sort();
        write_names(&names)?;
    }
    Ok(())
}

pub fn delete(name: &str) -> Result<(), String> {
    delete_with(name, store::remove)
}

fn delete_with(name: &str, remove: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
    if !is_name(name) {
        return Err("Invalid secret name".into());
    }
    let _guard = NAMES_LOCK.lock().map_err(|_| "secrets lock unavailable")?;
    // The name stays on the list while the value may still be stored.
    remove(&format!("secret:{name}"))
        .map_err(|e| format!("The secret could not be deleted and is still stored: {e}"))?;
    let mut names = list();
    names.retain(|n| n != name);
    write_names(&names)
}

#[cfg(test)]
#[tokio::test]
async fn a_secret_that_could_not_be_deleted_stays_on_the_list() {
    let _env = crate::connections::tests::authorization::ENV_LOCK
        .lock()
        .await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", dir.path());
    set("stuck", "value").unwrap();
    let refused = delete_with("stuck", |_| Err("locked".into())).unwrap_err();
    assert!(refused.contains("still stored"), "{refused}");
    assert_eq!(list(), ["stuck"]);
    delete("stuck").unwrap();
    assert!(list().is_empty() && get("stuck").is_none());
    std::env::remove_var("LOORS_DATA_DIR");
}
/// Replaces `${VAR}` with the environment variable and `${secret:name}` with the named secret.
///
/// Only for text the workflow's author wrote: never run it over content that arrived from outside,
/// which could then ask for any secret. It reads the input once, so a value is never expanded again.
pub(crate) fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        let Some(len) = rest[start + 2..].find('}') else {
            break;
        };
        let name = &rest[start + 2..start + 2 + len];
        out.push_str(&rest[..start]);
        out.push_str(&match name.strip_prefix("secret:") {
            Some(secret) => get(secret).unwrap_or_default(),
            None => std::env::var(name).unwrap_or_default(),
        });
        rest = &rest[start + 3 + len..];
    }
    out + rest
}

#[cfg(test)]
#[test]
fn named_secrets_expand_once() {
    assert!(store::write("secret:expand-test", "${HOME}"));
    assert_eq!(
        expand_env_vars("k=${secret:expand-test}&x=${"),
        "k=${HOME}&x=${"
    );
}
