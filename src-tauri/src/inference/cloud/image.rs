//! Image generation through providers.

use super::*;

pub(super) const MAX_GENERATED_IMAGE: usize = 32 * 1024 * 1024;
pub(super) const MAX_IMAGE_JSON: usize = 48 * 1024 * 1024;

pub(super) async fn bounded_image_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err("Image API response exceeds size limit".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Failed reading image response")?
    {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err("Image API response exceeds size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// Provider-returned URLs are untrusted. Only fetch from the already
// configured origin, without credentials or redirects. Signed queries are OK.
pub(super) fn validate_image_url(base: &reqwest::Url, raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid generated image URL")?;
    if url.origin() != base.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Generated image URL must use the configured provider origin; request base64 output instead".into());
    }
    Ok(url)
}

pub(super) fn generated_image_extension(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        Ok("png")
    } else if bytes.len() >= 4
        && bytes.starts_with(&[0xff, 0xd8, 0xff])
        && bytes.ends_with(&[0xff, 0xd9])
    {
        Ok("jpg")
    } else if bytes.len() >= 16 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Ok("webp")
    } else {
        Err("Generated image is not a supported PNG, JPEG or WebP payload".into())
    }
}

// Built-in providers whose API serves OpenAI-style /images/generations.
// Every other built-in is chat-only, so an image prompt must never go there.
// Custom providers are the user's own endpoints and stay eligible.
pub(super) const IMAGE_CAPABLE_BUILTINS: &[&str] = &["openai", "gemini", "xai", "together", "zai"];

pub(super) fn can_generate_images(provider: &CloudProviderConfig, builtin_ids: &[String]) -> bool {
    let Ok(url) = parsed_provider_url(&provider.base_url) else {
        return false;
    };
    let loopback = is_loopback_provider(&url);
    let has_credential = !provider.api_key.trim().is_empty() || provider.api_key_is_ref;
    let capable = loopback
        || IMAGE_CAPABLE_BUILTINS.contains(&provider.id.as_str())
        || !builtin_ids.iter().any(|id| id == &provider.id);
    provider.enabled && capable && (has_credential || loopback)
}

pub(super) fn pick_image_provider(
    providers: Vec<CloudProviderConfig>,
) -> Option<CloudProviderConfig> {
    let builtin_ids: Vec<String> = default_providers().into_iter().map(|p| p.id).collect();
    providers
        .into_iter()
        .find(|p| can_generate_images(p, &builtin_ids))
}

pub async fn generate_image_cloud(
    prompt: &str,
    size: &str,
    model_opt: Option<&str>,
    out_dir: &Path,
) -> Result<String, String> {
    let provider = pick_image_provider(load_cloud_providers())
        .ok_or_else(|| {
            "No enabled image provider found. Configure OpenAI, Gemini, xAI, Together, Z.ai, a custom endpoint or a local image endpoint in Settings -> APIs / Cloud.".to_string()
        })?;

    let base = parsed_provider_url(&provider.base_url)?;
    let api_key = provider_api_key(&provider).await?;
    if api_key.is_empty() && !is_loopback_provider(&base) {
        return Err("Image provider credential is unavailable".into());
    }
    let url = format!(
        "{}/images/generations",
        provider.base_url.trim().trim_end_matches('/')
    );
    let model = model_opt
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("gpt-image-1");

    let body = json!({
        "model": model,
        "prompt": prompt,
        "size": if size.trim().is_empty() { "1024x1024" } else { size.trim() },
        "n": 1,
        "response_format": "b64_json",
    });

    let client = provider_client(&provider.base_url)?
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut req = client.post(&url).json(&body);
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Image generation request failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!("Image API error {status}"));
    }

    let raw = bounded_image_body(resp, MAX_IMAGE_JSON).await?;
    let payload: Value = serde_json::from_slice(&raw).map_err(|_| "Invalid image API JSON")?;
    drop(raw);
    let first = payload
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "Image API returned empty data array.".to_string())?;

    let bytes = if let Some(b64) = first.get("b64_json").and_then(|v| v.as_str()) {
        use base64::Engine;
        if b64.len() > MAX_GENERATED_IMAGE.div_ceil(3) * 4 {
            return Err("Encoded generated image exceeds size limit".into());
        }
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Failed to decode base64 image: {e}"))?
    } else if let Some(img_url) = first.get("url").and_then(|v| v.as_str()) {
        let download_url = validate_image_url(&base, img_url)?;
        let response = client
            .get(download_url)
            .send()
            .await
            .map_err(|_| "Failed downloading generated image")?;
        if !response.status().is_success() {
            return Err(format!(
                "Generated image download returned HTTP {}",
                response.status()
            ));
        }
        bounded_image_body(response, MAX_GENERATED_IMAGE).await?
    } else {
        return Err("Image API response contained neither b64_json nor url.".to_string());
    };

    if bytes.len() > MAX_GENERATED_IMAGE {
        return Err("Generated image exceeds size limit".into());
    }
    let extension = generated_image_extension(&bytes)?;
    use std::io::Write;
    fs::create_dir_all(out_dir).map_err(|e| format!("Failed creating output dir: {e}"))?;
    let mut temporary = tempfile::Builder::new()
        .prefix("img-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(out_dir)
        .map_err(|e| e.to_string())?;
    temporary.write_all(&bytes).map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    let (_, dest) = temporary
        .keep()
        .map_err(|e| format!("Failed saving generated image: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}
