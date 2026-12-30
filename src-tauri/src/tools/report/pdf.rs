//! PDF export through the system browser's print-to-PDF.

use std::io::Write as _;
use std::time::Duration;
use tempfile::NamedTempFile;

pub(super) async fn write_pdf(staged: &mut NamedTempFile, html: &str) -> Result<(), String> {
    let browser = crate::tools::browser::find_system_browser()
        .ok_or("Install Chrome, Chromium or Edge to generate PDFs.")?;
    let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
    let html_path = temp.path().join("report.html");
    let pdf = temp.path().join("report.pdf");
    let profile = temp.path().join("profile");
    let stderr_path = temp.path().join("browser-stderr.log");
    let stderr_file = std::fs::File::create(&stderr_path).map_err(|error| error.to_string())?;
    tokio::fs::write(&html_path, html)
        .await
        .map_err(|error| error.to_string())?;
    let html_url =
        reqwest::Url::from_file_path(&html_path).map_err(|_| "Invalid temporary HTML path.")?;

    let mut command = crate::host_env::host(tokio::process::Command::new(&browser));
    command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr_file)
        .args([
            "--headless",
            "--no-first-run",
            "--disable-background-networking",
            "--no-pdf-header-footer",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--print-to-pdf={}", pdf.display()))
        .arg(html_url.as_str());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    // Chromium subprocesses can keep inherited pipes open after the launcher exits.
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the browser to export PDF: {error}"))?;
    drop(command);
    let diagnostic = || {
        let stderr_bytes = std::fs::read(&stderr_path).unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let message = stderr
            .lines()
            .rev()
            .find(|line| {
                let line = line.to_ascii_lowercase();
                line.contains("print") || line.contains("pdf")
            })
            .or_else(|| stderr.lines().rev().find(|line| !line.trim().is_empty()));
        let detail: String = message
            .unwrap_or("no diagnostics in stderr")
            .chars()
            .take(500)
            .collect();
        format!("{}: {detail}", browser.display())
    };
    let status = tokio::time::timeout(Duration::from_secs(45), child.wait())
        .await
        .map_err(|_| format!("Timed out generating the PDF. {}", diagnostic()))?
        .map_err(|error| format!("Could not wait for the browser to export PDF: {error}"))?;
    if !status.success() {
        return Err(format!(
            "The browser could not generate the PDF ({status}). {}",
            diagnostic()
        ));
    }
    // Some launchers (Edge on Windows) exit before the browser process they started has written
    // the file, so wait for the whole of it instead of trusting the exit.
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    let bytes = loop {
        let read = match tokio::fs::read(&pdf).await {
            Ok(bytes) if is_whole_pdf(&bytes) => break bytes,
            other => other,
        };
        if std::time::Instant::now() >= deadline {
            return Err(match read {
                Ok(_) => "The browser did not produce a valid PDF.".into(),
                Err(error) => format!(
                    "The browser did not produce the PDF ({status}): {error}. {}",
                    diagnostic()
                ),
            });
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    staged.write_all(&bytes).map_err(|error| error.to_string())
}

/// A PDF ends with `%%EOF`; without it the browser is still writing.
fn is_whole_pdf(bytes: &[u8]) -> bool {
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    bytes.starts_with(b"%PDF-") && tail.windows(5).any(|w| w == b"%%EOF")
}

#[cfg(test)]
#[test]
fn a_pdf_is_whole_once_it_has_its_end_mark() {
    assert!(is_whole_pdf(b"%PDF-1.4 ... %%EOF\n"));
    assert!(!is_whole_pdf(b"%PDF-1.4 ..."));
    assert!(!is_whole_pdf(b""));
}
