//! Provider files, addresses and answers that try to break the rules.

use super::*;
use crate::inference::ModelError;
use std::os::unix::fs::{symlink, PermissionsExt};
#[test]
fn private_config_and_symlink_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    save_cloud_providers_to(&path, &default_providers()).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let link = dir.path().join("link.json");
    symlink(&path, &link).unwrap();
    assert!(read_provider_config(&link).is_err());
    assert!(save_cloud_providers_to(&link, &default_providers()).is_err());
}
#[test]
fn generated_image_downloads_cannot_change_origin() {
    let base = parsed_provider_url("https://example.com/v1").unwrap();
    assert!(validate_image_url(&base, "https://example.com/image.png?signature=test").is_ok());
    for url in [
        "https://other.example/img.png",
        "http://example.com/image.png",
        "http://127.0.0.1/private",
        "https://example.com:444/image.png",
        "https://user@example.com/image.png",
        "file:///tmp/image.png",
    ] {
        assert!(validate_image_url(&base, url).is_err());
    }
}

#[test]
fn generated_image_extension_rejects_non_image_payloads() {
    let mut png = vec![0; 33];
    png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    png[12..16].copy_from_slice(b"IHDR");
    assert_eq!(generated_image_extension(&png).unwrap(), "png");
    assert_eq!(
        generated_image_extension(&[0xff, 0xd8, 0xff, 0xff, 0xd9]).unwrap(),
        "jpg"
    );
    assert!(generated_image_extension(b"<html>error</html>").is_err());
    assert!(generated_image_extension(b"<svg/>").is_err());
    assert!(generated_image_extension(b"").is_err());
}

#[test]
fn provider_url_validation_uses_host_and_requires_remote_tls() {
    for local in [
        "http://localhost:11434/v1",
        "http://127.0.0.1:1234/v1",
        "http://[::1]:8080/v1",
        "http://127.0.0.2/v1",
    ] {
        assert!(is_loopback_provider(&parsed_provider_url(local).unwrap()));
    }
    for remote in [
        "https://localhost.example.com/v1",
        "https://example.com/localhost",
        "https://example.com/127.0.0.1",
        "https://api.openai.com/v1",
    ] {
        assert!(!is_loopback_provider(&parsed_provider_url(remote).unwrap()));
    }
    for invalid in [
        "http://example.com/v1",
        "http://192.168.1.2/v1",
        "http://localhost.example.com/v1",
        "https://user:pass@example.com/v1",
        "https://example.com/v1?key=secret",
        "https://example.com/v1#fragment",
        "file:///etc/passwd",
        "ftp://localhost/v1",
    ] {
        assert!(parsed_provider_url(invalid).is_err(), "accepted {invalid}");
    }
}

#[test]
fn cloud_sse_and_output_limits_are_enforced_before_append() {
    let mut line = vec![0; MAX_CLOUD_SSE_LINE - 1];
    assert!(append_cloud_sse(&mut line, b"x").is_ok());
    assert!(append_cloud_sse(&mut line, b"x").is_err());
    assert_eq!(line.len(), MAX_CLOUD_SSE_LINE);
    let mut output = MAX_CLOUD_OUTPUT - 1;
    assert!(charge_cloud_output(&mut output, 1).is_ok());
    assert!(charge_cloud_output(&mut output, 1).is_err());
    assert_eq!(output, MAX_CLOUD_OUTPUT);
}

#[tokio::test]
async fn cloud_cancellation_interrupts_pending_reads() {
    let flag = Arc::new(AtomicBool::new(false));
    let other = flag.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        other.store(true, Ordering::SeqCst);
    });
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        cloud_wait(std::future::pending::<()>(), Some(&flag)),
    )
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), ModelError::Cancelled);
}
