//! Provider keys in the system's credential store, tied to the address they are for.

use super::providers::CloudProviderConfig;
use super::stream::{resolve_api_key, validate_provider_url};

// Bind credentials to a specific provider and endpoint. Reusing a keyring
// reference after a URL change must never send the stored key to the new host.
pub(super) fn provider_credential_binding(provider: &CloudProviderConfig) -> String {
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_vec(&(&provider.id, &provider.kind, &provider.base_url))
        .expect("serializing string tuple");
    hex::encode(Sha256::digest(identity))
}

pub(crate) fn keyring_reference_parts(reference: &str) -> Option<(&str, &str)> {
    let rest = reference.strip_prefix("keyring:loors-v1:")?;
    let (binding, nonce) = rest.split_once(':')?;
    if binding.len() == 64
        && nonce.len() == 32
        && binding
            .bytes()
            .chain(nonce.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        Some((binding, nonce))
    } else {
        None
    }
}

// Credential storage is mandatory for literal keys on every desktop platform.
// No environment variable can opt out of secure persistence.
#[cfg(target_os = "macos")]
pub(super) fn macos_keychain(reference: &str, secret: Option<&str>) -> Result<String, String> {
    use crate::native_credentials::macos;
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    let account = format!("{binding}/{nonce}");
    const SERVICE: &str = "dev.loors.studio.cloud.v1";
    if let Some(secret) = secret {
        if !valid_native_secret(secret) {
            return Err("Invalid native credential".into());
        }
        macos::write(SERVICE, &account, secret.as_bytes())?;
        return Ok(String::new());
    }
    let bytes = macos::read(SERVICE, &account)?.ok_or("macOS Keychain credential unavailable")?;
    let text = String::from_utf8(bytes).map_err(|_| "Invalid native credential encoding")?;
    if !valid_native_secret(&text) {
        return Err("Invalid native credential".into());
    }
    Ok(text)
}

#[cfg(target_os = "linux")]
pub(super) fn linux_secret_service(
    reference: &str,
    secret: Option<&str>,
) -> Result<String, String> {
    linux_secret_service_operation(reference, secret, false)
}

#[cfg(target_os = "linux")]
pub(super) fn linux_secret_service_operation(
    reference: &str,
    secret: Option<&str>,
    remove: bool,
) -> Result<String, String> {
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    if let Some(value) = secret {
        if !valid_native_secret(value) {
            return Err("Invalid native credential".into());
        }
    }
    let value = crate::linux_secret::operate(
        crate::linux_secret::CredentialScope::Provider,
        binding,
        nonce,
        secret,
        remove,
    )?;
    if !remove && secret.is_none() && !valid_native_secret(&value) {
        return Err("Invalid native credential".into());
    }
    Ok(value)
}

#[cfg(windows)]
pub(super) fn windows_credential_manager(
    reference: &str,
    secret: Option<&str>,
) -> Result<String, String> {
    let (binding, nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    let target = format!("Loors/cloud/v1/{binding}/{nonce}");
    if let Some(value) = secret {
        if !valid_native_secret(value) {
            return Err("Invalid native credential".into());
        }
        crate::native_credentials::windows::write(&target, value.as_bytes())?;
        return Ok(String::new());
    }
    let bytes = crate::native_credentials::windows::read(&target)?
        .ok_or("Windows Credential Manager credential unavailable")?;
    let text = String::from_utf8(bytes).map_err(|_| "Invalid native credential encoding")?;
    if !valid_native_secret(&text) {
        return Err("Invalid native credential".into());
    }
    Ok(text)
}

pub(super) fn valid_native_secret(secret: &str) -> bool {
    !secret.is_empty() && secret.len() <= 4096 && secret.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub(crate) fn remove_native_credential(reference: &str) -> Result<(), String> {
    let (_binding, _nonce) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    #[cfg(target_os = "linux")]
    {
        linux_secret_service_operation(reference, None, true).map(|_| ())
    }
    #[cfg(windows)]
    {
        crate::native_credentials::windows::remove(&format!("Loors/cloud/v1/{_binding}/{_nonce}"))
    }
    #[cfg(target_os = "macos")]
    {
        crate::native_credentials::macos::remove(
            "dev.loors.studio.cloud.v1",
            &format!("{_binding}/{_nonce}"),
        )
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err("Native credential removal unsupported".into())
    }
}

pub(super) fn native_references(
    providers: &[CloudProviderConfig],
) -> std::collections::HashSet<String> {
    providers
        .iter()
        .filter_map(|p| {
            let reference = &p.api_key_store;
            let (binding, _) = keyring_reference_parts(reference)?;
            (binding == provider_credential_binding(p)).then(|| reference.clone())
        })
        .collect()
}

// Newly allocated credentials are discarded on ordinary save failures. Never
// remove old entries until the replacement config is successfully published.
#[derive(Default)]
pub(crate) struct NativeCredentialTransaction {
    created: Vec<String>,
    committed: bool,
}
impl NativeCredentialTransaction {
    pub(super) fn store(
        &mut self,
        provider: &CloudProviderConfig,
        secret: &str,
    ) -> Result<String, String> {
        validate_provider_url(&provider.base_url)?;
        self.store_bound(&provider_credential_binding(provider), secret)
    }
    pub(crate) fn store_bound(&mut self, binding: &str, secret: &str) -> Result<String, String> {
        let reference = store_bound_native_credential(binding, secret)?;
        self.created.push(reference.clone());
        Ok(reference)
    }
    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
}
impl Drop for NativeCredentialTransaction {
    fn drop(&mut self) {
        if !self.committed {
            for reference in &self.created {
                if remove_native_credential(reference).is_err() {
                    log::warn!("Unable to clean up a newly allocated credential");
                }
            }
        }
    }
}

pub(super) fn store_bound_native_credential(binding: &str, secret: &str) -> Result<String, String> {
    if !valid_native_secret(secret) {
        return Err("Native credentials must be printable ASCII, 1 to 4096 bytes".into());
    }
    if binding.len() != 64 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid credential binding".into());
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot generate credential identifier")?;
    let reference = format!("keyring:loors-v1:{}:{}", binding, hex::encode(nonce));
    #[cfg(target_os = "linux")]
    {
        let result = linux_secret_service(&reference, Some(secret)).and_then(|_| {
            if linux_secret_service(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                log::warn!("Failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(windows)]
    {
        let result = windows_credential_manager(&reference, Some(secret)).and_then(|_| {
            if windows_credential_manager(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                log::warn!("Failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(target_os = "macos")]
    {
        let result = macos_keychain(&reference, Some(secret)).and_then(|_| {
            if macos_keychain(&reference, None)? != secret {
                return Err("Native credential verification failed".into());
            }
            Ok(())
        });
        if let Err(error) = result {
            // A failed store or read-back may still have created the entry.
            // The fresh random reference belongs only to this attempt.
            if remove_native_credential(&reference).is_err() {
                log::warn!("Failed to clean up an unverified native credential");
            }
            return Err(error);
        }
        Ok(reference)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = reference;
        Err("Native credential storage is not supported on this platform".into())
    }
}

pub(crate) fn read_bound_native_credential(
    binding: &str,
    reference: &str,
) -> Result<String, String> {
    let (actual, _) =
        keyring_reference_parts(reference).ok_or("Invalid native credential reference")?;
    if actual != binding {
        return Err("Credential binding mismatch".into());
    }
    #[cfg(target_os = "linux")]
    {
        linux_secret_service(reference, None)
    }
    #[cfg(windows)]
    {
        windows_credential_manager(reference, None)
    }
    #[cfg(target_os = "macos")]
    {
        macos_keychain(reference, None)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err("Native credential storage unsupported".into())
    }
}

pub(super) fn resolve_provider_api_key(provider: &CloudProviderConfig) -> Result<String, String> {
    let reference = if provider.api_key_is_ref {
        &provider.api_key_store
    } else {
        &provider.api_key
    };
    if reference.starts_with("keyring:") {
        return read_bound_native_credential(&provider_credential_binding(provider), reference);
    }
    Ok(resolve_api_key(
        &provider.api_key,
        provider.api_key_is_ref,
        &provider.api_key_store,
    ))
}
