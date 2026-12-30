use super::*;
use crate::connections::tests::authorization::ENV_LOCK;
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The request line of an upload and what it carried.
type Stored = (String, Vec<u8>);

/// A pretend Drive with one folder (`FOLDER1234`) and a few files in it.
struct Fake {
    base: String,
    /// What each upload stored, with the request line that carried it.
    stored: Arc<Mutex<Vec<Stored>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

async fn fake_drive(existing: bool) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stored = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let fake = Fake {
        base: base.clone(),
        stored: stored.clone(),
        requests: requests.clone(),
    };
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut data = Vec::new();
            let mut chunk = [0u8; 8192];
            let (head, body) = loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                data.extend_from_slice(&chunk[..n]);
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..at]).to_string();
                    let length = head
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").map(str::to_string))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if data.len() >= at + 4 + length {
                        break (head, data[at + 4..].to_vec());
                    }
                }
                if n == 0 {
                    break (String::new(), Vec::new());
                }
            };
            let line = head.lines().next().unwrap_or_default().to_string();
            let token = head.to_ascii_lowercase().contains("authorization: bearer");
            requests
                .lock()
                .unwrap()
                .push(format!("{line} token={token}"));
            let mut extra = String::new();
            let (status, payload): (u16, Vec<u8>) = if line.starts_with("POST /token") {
                (
                    200,
                    json!({"access_token": "t", "expires_in": 3600})
                        .to_string()
                        .into_bytes(),
                )
            } else if line.starts_with("POST /upload/") || line.starts_with("PATCH /upload/") {
                let target = line.split_whitespace().nth(1).unwrap_or_default();
                extra = format!(
                    "Location: {base}/session?for={}\r\n",
                    target.replace(['?', '&'], "_")
                );
                if line.starts_with("POST") {
                    assert!(
                        String::from_utf8_lossy(&body).contains("FOLDER1234"),
                        "{body:?}"
                    );
                }
                (200, Vec::new())
            } else if line.starts_with("PUT /session") {
                let target = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                stored.lock().unwrap().push((target, body));
                (
                    200,
                    json!({"webViewLink": "https://drive.google.com/file/d/NEW/view"})
                        .to_string()
                        .into_bytes(),
                )
            } else if line.contains("/files/FOLDER1234?") {
                (
                    200,
                    json!({"id": "FOLDER1234", "name": "Facturas", "mimeType": FOLDER})
                        .to_string()
                        .into_bytes(),
                )
            } else if line.contains("/files/FILE123456?") && line.contains("alt=media") {
                (200, b"PDFDATA".to_vec())
            } else if line.contains("/files/FILE123456?") {
                (200, json!({"id": "FILE123456", "name": "f.pdf", "mimeType": "application/pdf", "size": "7"}).to_string().into_bytes())
            } else if line.contains("/files/SHEET12345?") {
                (
                    200,
                    json!({"id": "SHEET12345", "name": "Gastos", "mimeType": SHEET})
                        .to_string()
                        .into_bytes(),
                )
            } else if line.contains("/files/SHEET12345/export?") {
                assert!(line.contains("spreadsheetml.sheet"), "{line}");
                (200, b"XLSXDATA".to_vec())
            } else if line.starts_with("GET /drive/v3/files?q=") {
                let files = if existing {
                    json!([{"id": "OLDFILE1234", "mimeType": "application/pdf"}])
                } else {
                    json!([])
                };
                (200, json!({"files": files}).to_string().into_bytes())
            } else {
                (404, b"{}".to_vec())
            };
            let reply = format!(
                "HTTP/1.1 {status} X\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.write_all(&payload).await;
            let _ = socket.shutdown().await;
        }
    });
    fake
}

async fn with_google<T>(fake: &Fake, body: impl std::future::Future<Output = T>) -> T {
    let _serial = ENV_LOCK.lock().await;
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", data.path());
    std::env::set_var("LOORS_TEST_DRIVE_SECRET", "s3cret");
    crate::connections::save_connection(crate::connections::Connection {
        id: "drive-test".into(),
        preset: "google".into(),
        grant: "client_credentials".into(),
        client_id: "app".into(),
        client_secret: "${LOORS_TEST_DRIVE_SECRET}".into(),
        token_url: format!("{}/token", fake.base),
        allowed_hosts: vec!["127.0.0.1".into()],
        ..Default::default()
    })
    .unwrap();
    let out = body.await;
    std::env::remove_var("LOORS_DATA_DIR");
    out
}

async fn run(
    fake: &Fake,
    workspace: &str,
    op: &str,
    link: &str,
    local: &str,
    name: &str,
) -> Result<String, String> {
    with_google(
        fake,
        crate::tools::cloud_file::run_at(
            &fake.base,
            workspace,
            "drive-test",
            op,
            link,
            local,
            name,
        ),
    )
    .await
}

#[test]
fn the_id_is_found_in_every_kind_of_link() {
    for link in [
        "https://drive.google.com/file/d/FILE123456/view?usp=sharing",
        "https://drive.google.com/drive/folders/FILE123456?usp=sharing",
        "https://docs.google.com/spreadsheets/d/FILE123456/edit#gid=0",
        "https://drive.google.com/open?id=FILE123456",
        "FILE123456",
    ] {
        assert_eq!(file_id(link).unwrap(), "FILE123456", "{link}");
    }
    for bad in [
        "https://evil.example.com/file/d/FILE123456",
        "http://drive.google.com/file/d/FILE123456",
        "https://drive.google.com/",
        "short",
        "not a link/../x",
    ] {
        assert!(file_id(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn a_drive_file_or_sheet_comes_into_the_workspace() {
    let fake = fake_drive(false).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    run(&fake, workspace, "download", "FILE123456", "f.pdf", "")
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path().join("f.pdf")).unwrap(), b"PDFDATA");
    run(
        &fake,
        workspace,
        "download",
        "https://docs.google.com/spreadsheets/d/SHEET12345/edit",
        "g.xlsx",
        "",
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("g.xlsx")).unwrap(),
        b"XLSXDATA"
    );
    let error = run(&fake, workspace, "download", "FOLDER1234", "x", "")
        .await
        .unwrap_err();
    assert!(error.contains("folder"), "{error}");
}

#[tokio::test]
async fn an_upload_makes_a_new_file_or_replaces_the_one_with_that_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("informe.pdf"), b"REPORT").unwrap();
    let workspace = dir.path().to_str().unwrap();

    let fake = fake_drive(false).await;
    let out = run(
        &fake,
        workspace,
        "upload",
        "FOLDER1234",
        "informe.pdf",
        "o'brien.pdf",
    )
    .await
    .unwrap();
    assert_eq!(out, "https://drive.google.com/file/d/NEW/view");
    assert_eq!(fake.stored.lock().unwrap()[0].1, b"REPORT");
    let requests = fake.requests.lock().unwrap().join("\n");
    assert!(
        requests.contains("o%27brien.pdf")
            || requests.contains("o%5C%27brien.pdf")
            || requests.contains("%5C%27brien"),
        "{requests}"
    );
    assert!(
        requests.contains("POST /upload/drive/v3/files?uploadType=resumable"),
        "{requests}"
    );

    let fake = fake_drive(true).await;
    run(&fake, workspace, "upload", "FOLDER1234", "informe.pdf", "")
        .await
        .unwrap();
    let requests = fake.requests.lock().unwrap().join("\n");
    assert!(
        requests.contains("PATCH /upload/drive/v3/files/OLDFILE1234"),
        "{requests}"
    );
    assert!(!requests.contains("POST /upload/"), "{requests}");

    // A link to a file replaces its content; the session address gets no token.
    let fake = fake_drive(false).await;
    run(&fake, workspace, "upload", "FILE123456", "informe.pdf", "")
        .await
        .unwrap();
    let requests = fake.requests.lock().unwrap().clone();
    assert!(requests
        .iter()
        .any(|r| r.starts_with("PATCH /upload/drive/v3/files/FILE123456")));
    assert!(requests
        .iter()
        .filter(|r| r.starts_with("PUT /session"))
        .all(|r| r.ends_with("token=false")));
}
