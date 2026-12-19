use super::*;
use crate::connections::tests::a_connection::ENV_LOCK;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A pretend Graph holding one workbook. The first `stale` uploads find it changed.
struct Fake {
    base: String,
    file: Arc<Mutex<Vec<u8>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

async fn fake_graph(file: Vec<u8>, stale: usize) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let file = Arc::new(Mutex::new(file));
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let fake = Fake {
        base: base.clone(),
        file: file.clone(),
        requests: requests.clone(),
    };
    let stale = Arc::new(Mutex::new(stale));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut data = Vec::new();
            let mut chunk = [0u8; 8192];
            let (head, body) = loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                data.extend_from_slice(&chunk[..n]);
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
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
            let token = head.contains("authorization: bearer");
            requests
                .lock()
                .unwrap()
                .push(format!("{line} token={token}"));
            let mut extra = String::new();
            let (status, payload): (u16, Vec<u8>) = if line.starts_with("post /token") {
                let body = json!({"access_token": "t", "expires_in": 3600});
                (200, body.to_string().into_bytes())
            } else if line.contains("/shares/u!") {
                let body = json!({"id": "i1", "name": "gastos.xlsx", "eTag": "v1",
                    "size": 10, "parentReference": {"driveId": "d1"}});
                (200, body.to_string().into_bytes())
            } else if line.contains("/items/i1/content") {
                extra = format!("Location: {base}/download\r\n");
                (302, Vec::new())
            } else if line.starts_with("get /download") {
                (200, file.lock().unwrap().clone())
            } else if line.contains("createuploadsession") {
                assert!(head.contains("if-match: v1"), "{head}");
                let mut left = stale.lock().unwrap();
                if *left > 0 {
                    *left -= 1;
                    (412, b"{}".to_vec())
                } else {
                    let body = json!({"uploadUrl": format!("{base}/upload")});
                    (200, body.to_string().into_bytes())
                }
            } else if line.starts_with("put /upload") {
                *file.lock().unwrap() = body;
                (201, b"{}".to_vec())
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

async fn workbook() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    crate::tools::spreadsheet::create_workbook(
        dir.path().to_str().unwrap(),
        "a.xlsx",
        json!([{"name": "Data", "rows": [{"name": "Ana", "total": 5}]}]),
    )
    .await
    .unwrap();
    std::fs::read(dir.path().join("a.xlsx")).unwrap()
}

async fn run(fake: &Fake) -> Result<String, String> {
    let _serial = ENV_LOCK.lock().await;
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", data.path());
    std::env::set_var("LOORS_TEST_GRAPH_SECRET", "s3cret");
    crate::connections::save_connection(crate::connections::Connection {
        id: "graph-test".into(),
        grant: "client_credentials".into(),
        client_id: "app".into(),
        client_secret: "${LOORS_TEST_GRAPH_SECRET}".into(),
        token_url: format!("{}/token", fake.base),
        allowed_hosts: vec!["127.0.0.1".into()],
        ..Default::default()
    })
    .unwrap();
    let rows = vec![json!({"name": "Luis", "total": 3})
        .as_object()
        .unwrap()
        .clone()];
    let out = write_rows(
        &fake.base,
        "graph-test",
        "https://contoso.sharepoint.com/:x:/s/gastos",
        "",
        "",
        rows,
    )
    .await;
    std::env::remove_var("LOORS_DATA_DIR");
    out
}

#[tokio::test]
async fn rows_reach_a_shared_workbook_even_after_someone_else_saved_it() {
    let fake = fake_graph(workbook().await, 1).await;
    let out = run(&fake).await.unwrap();
    assert!(
        out.contains("1 rows added") && out.contains("gastos.xlsx"),
        "{out}"
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.xlsx");
    std::fs::write(&path, &*fake.file.lock().unwrap()).unwrap();
    let text = crate::tools::docs::read_document_or_text_sync(&path).unwrap();
    assert!(
        text.contains("Ana") && text.matches("Luis").count() == 1,
        "{text}"
    );

    // The short-lived addresses get no token.
    let requests = fake.requests.lock().unwrap().clone();
    for line in &requests {
        if line.starts_with("get /download") || line.starts_with("put /upload") {
            assert!(line.ends_with("token=false"), "{line}");
        }
    }
}

#[tokio::test]
async fn a_workbook_that_keeps_changing_is_left_alone() {
    let original = workbook().await;
    let fake = fake_graph(original.clone(), ATTEMPTS as usize).await;
    let error = run(&fake).await.unwrap_err();
    assert!(error.contains("kept changing"), "{error}");
    assert_eq!(*fake.file.lock().unwrap(), original);
}
