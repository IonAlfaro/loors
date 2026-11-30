//! Authenticated session payload framing. Key custody is deliberately separate.
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

pub(super) const MAGIC: &[u8] = b"LOORS-SESSION-AEAD-V1\0";
const NONCE_BYTES: usize = 12;
const MAX_PAYLOAD: usize = super::MAX_SESSION_BYTES;

fn associated_data(binding: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.extend_from_slice(binding.as_bytes());
    aad
}

pub(super) fn seal(key: &[u8; 32], binding: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if plaintext.len() > MAX_PAYLOAD { return Err("Session exceeds size limit".into()); }
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, key)
        .map_err(|_| "Invalid session encryption key")?);
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot generate encryption nonce")?;
    let mut payload = plaintext.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce),
        Aad::from(associated_data(binding)), &mut payload)
        .map_err(|_| "Session encryption failed")?;
    let mut framed = MAGIC.to_vec();
    framed.extend_from_slice(&nonce);
    framed.extend_from_slice(&payload);
    Ok(framed)
}

pub(super) fn open(key: &[u8; 32], binding: &str, framed: &[u8]) -> Result<Vec<u8>, String> {
    let body = framed.strip_prefix(MAGIC).ok_or("Unknown encrypted session format")?;
    if body.len() < NONCE_BYTES + aead::AES_256_GCM.tag_len()
        || body.len() > NONCE_BYTES + MAX_PAYLOAD + aead::AES_256_GCM.tag_len() {
        return Err("Invalid encrypted session size".into());
    }
    let nonce = Nonce::try_assume_unique_for_key(&body[..NONCE_BYTES])
        .map_err(|_| "Invalid session nonce")?;
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, key)
        .map_err(|_| "Invalid session encryption key")?);
    let mut payload = body[NONCE_BYTES..].to_vec();
    let plaintext = key.open_in_place(nonce, Aad::from(associated_data(binding)), &mut payload)
        .map_err(|_| "Session authentication failed")?;
    Ok(plaintext.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authenticated_roundtrip_and_binding() {
        let key = [7; 32];
        let data = b"private conversation";
        let encrypted = seal(&key, "session-a", data).unwrap();
        assert_eq!(open(&key, "session-a", &encrypted).unwrap(), data);
        assert_ne!(encrypted, seal(&key, "session-a", data).unwrap());
        assert!(open(&key, "session-b", &encrypted).is_err());
        assert!(open(&[8; 32], "session-a", &encrypted).is_err());
        let mut damaged = encrypted;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(open(&key, "session-a", &damaged).is_err());
        assert!(open(&key, "session-a", &damaged[..MAGIC.len()]).is_err());
    }
}

#[cfg(target_os = "macos")]
pub(super) fn macos_key(dir: &std::path::Path, create: bool) -> Result<[u8; 32], String> {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::io::Read;
    const SERVICE: &str = "dev.loors.studio.sessions.v1";
    const ACCOUNT: &str = "aes-256-gcm";
    // Serialize first-use key creation across cooperating processes.
    let _lock = super::lock_session_storage(dir, "_session_crypto_key")?;
    match get_generic_password(SERVICE, ACCOUNT) {
        Ok(bytes) => return bytes.try_into().map_err(|_| "Invalid Keychain session key".into()),
        Err(error) if error.code() == -25300 && create => {},
        Err(_) => return Err("Session encryption key unavailable in macOS Keychain".into()),
    }
    // Never generate a replacement key while encrypted histories exist.
    for entry in std::fs::read_dir(dir).map_err(|_| "Cannot inspect session storage")? {
        let path = entry.map_err(|_| "Cannot inspect session storage entry")?.path();
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("json" | "backup")) {
            continue;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let mut file = super::open_session_storage_file(&path, options)?;
        let mut prefix = Vec::new();
        file.by_ref().take(MAGIC.len() as u64).read_to_end(&mut prefix)
            .map_err(|_| "Cannot inspect existing session encryption")?;
        if prefix == MAGIC {
            return Err("Existing encrypted sessions require their original Keychain key".into());
        }
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| "Cannot generate session encryption key")?;
    set_generic_password(SERVICE, ACCOUNT, &key)
        .map_err(|_| "Cannot store session encryption key in macOS Keychain")?;
    let stored = get_generic_password(SERVICE, ACCOUNT)
        .map_err(|_| "Cannot verify Keychain session key")?;
    if stored.as_slice() != key.as_slice() {
        return Err("Keychain session key verification failed".into());
    }
    Ok(key)
}
