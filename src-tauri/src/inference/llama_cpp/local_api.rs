//! The private connection to the local server: loopback only, with a random key.

use std::sync::OnceLock;
use std::time::Duration;

// The embedded runtime is a loopback-only service. Never send local prompts
// or tool payloads through an environment proxy or follow HTTP redirects.
pub(super) fn build_local_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(300))
        .build()
}

pub(super) fn local_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            build_local_client().map_err(|e| format!("Cannot initialize local HTTP client: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(super) fn runtime_random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot obtain randomness for local runtime")?;
    Ok(bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(""))
}

pub(super) fn authenticate_local(
    request: reqwest::RequestBuilder,
    key: Option<&str>,
) -> reqwest::RequestBuilder {
    match key {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

pub(super) fn local_api_key_file() -> Result<(String, tempfile::NamedTempFile), String> {
    use std::io::Write;
    let key = runtime_random_token()?;
    let mut file = tempfile::NamedTempFile::new()
        .map_err(|_| "Cannot create local runtime credential file")?;
    file.write_all(key.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| "Cannot initialize local runtime credential file")?;
    Ok((key, file))
}
