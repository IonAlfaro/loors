//! Secrets for a server with no system credential store: `vault.json` in the data directory,
//! each value sealed with AES-256-GCM under a key read from `LOORS_SECRET_KEY_FILE`. The key
//! file lives outside that directory, so a copy or backup of the data alone reveals nothing.

use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;
const MIN_KEY_BYTES: usize = 32;

pub(super) struct Vault {
    file: PathBuf,
    key: LessSafeKey,
}

/// `None` when no key file is configured, so the system credential store is used.
pub(super) fn configured() -> Option<Result<Vault, String>> {
    let key_file = std::env::var_os("LOORS_SECRET_KEY_FILE").filter(|v| !v.is_empty())?;
    Some(Vault::open(&super::data_dir(), Path::new(&key_file)))
}

impl Vault {
    fn open(data_dir: &Path, key_file: &Path) -> Result<Self, String> {
        let real = key_file
            .canonicalize()
            .map_err(|e| format!("Cannot read LOORS_SECRET_KEY_FILE: {e}"))?;
        if data_dir
            .canonicalize()
            .is_ok_and(|data| real.starts_with(data))
        {
            return Err("LOORS_SECRET_KEY_FILE must be outside the data directory".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&real)
                .map_err(|e| e.to_string())?
                .permissions()
                .mode();
            // Group or world write, or world read. Container secrets are often group-readable.
            if mode & 0o026 != 0 {
                return Err(
                    "LOORS_SECRET_KEY_FILE is open to other users: chmod 600 the file".into(),
                );
            }
        }
        let raw = fs::read(&real).map_err(|e| format!("Cannot read the secret key: {e}"))?;
        let material = raw.trim_ascii();
        if material.len() < MIN_KEY_BYTES {
            return Err("The secret key file needs at least 32 bytes of random text".into());
        }
        let digest = ring::digest::digest(&ring::digest::SHA256, material);
        let key = UnboundKey::new(&AES_256_GCM, digest.as_ref())
            .map_err(|_| "Cannot use the secret key")?;
        Ok(Self {
            file: data_dir.join("vault.json"),
            key: LessSafeKey::new(key),
        })
    }

    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        match fs::read_to_string(&self.file) {
            Ok(raw) => {
                serde_json::from_str(&raw).map_err(|e| format!("vault.json is not valid: {e}"))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("Cannot read vault.json: {e}")),
        }
    }

    /// Changes the file under a lock shared by every process that uses it.
    fn change(&self, edit: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<(), String> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.file.with_extension("lock"))
            .map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let mut entries = self.load()?;
        edit(&mut entries);
        let tmp = self.file.with_extension("json.tmp");
        let raw = serde_json::to_vec_pretty(&entries).map_err(|e| e.to_string())?;
        fs::write(&tmp, raw).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp, &self.file).map_err(|e| e.to_string())
    }

    pub(super) fn write(&self, name: &str, value: &str) -> Result<(), String> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| format!("No randomness available: {e}"))?;
        let mut sealed = value.as_bytes().to_vec();
        // The entry's name is authenticated, so one secret cannot be moved under another name.
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(name.as_bytes()),
                &mut sealed,
            )
            .map_err(|_| "Cannot encrypt the secret")?;
        let mut entry = nonce.to_vec();
        entry.extend(sealed);
        self.change(|entries| {
            entries.insert(name.to_string(), B64.encode(entry));
        })
    }

    pub(super) fn read(&self, name: &str) -> Option<String> {
        let entry = B64.decode(self.load().ok()?.get(name)?).ok()?;
        let (nonce, sealed) = entry.split_at_checked(NONCE_LEN)?;
        let mut sealed = sealed.to_vec();
        let plain = self
            .key
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).ok()?,
                Aad::from(name.as_bytes()),
                &mut sealed,
            )
            .ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), String> {
        self.change(|entries| {
            entries.remove(name);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_sealed_bound_to_their_name_and_need_the_key() {
        let data = tempfile::tempdir().unwrap();
        let keys = tempfile::tempdir().unwrap();
        let key = keys.path().join("key");
        let write_key = |path: &Path, content: &str| {
            fs::write(path, content).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            }
        };
        write_key(&key, &"k".repeat(40));
        let vault = Vault::open(data.path(), &key).unwrap();
        vault.write("secret:erp", "hunter2-value").unwrap();
        assert_eq!(vault.read("secret:erp").as_deref(), Some("hunter2-value"));
        let written = fs::read_to_string(data.path().join("vault.json")).unwrap();
        assert!(!written.contains("hunter2"));

        fs::write(
            data.path().join("vault.json"),
            written.replace("secret:erp", "secret:other"),
        )
        .unwrap();
        assert!(vault.read("secret:other").is_none());

        fs::write(data.path().join("vault.json"), written).unwrap();
        write_key(&key, &"z".repeat(40));
        let other = Vault::open(data.path(), &key).unwrap();
        assert!(other.read("secret:erp").is_none());

        let inside = data.path().join("key");
        write_key(&inside, &"k".repeat(40));
        assert!(Vault::open(data.path(), &inside).is_err());
        write_key(&key, "short");
        assert!(Vault::open(data.path(), &key).is_err());
        vault.remove("secret:erp").unwrap();
        assert!(vault.read("secret:erp").is_none());
    }
}
