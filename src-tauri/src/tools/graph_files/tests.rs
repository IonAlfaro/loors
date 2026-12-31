//! A pretend Microsoft Graph holding one file or folder, shared by the tests of the steps that
//! use it.

use crate::connections::tests::authorization::ENV_LOCK;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) struct Fake {
    pub(crate) base: String,
    /// The file as stored; an upload replaces it.
    pub(crate) file: Arc<Mutex<Vec<u8>>>,
    /// Each request as `line token=<sent> if_match=<sent>`, with the line in lower case.
    pub(crate) requests: Arc<Mutex<Vec<String>>>,
}

/// `shared` is what the link leads to. The first `stale` guarded uploads find the file changed.
pub(crate) async fn fake_graph(shared: Value, file: Vec<u8>, stale: usize) -> Fake {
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
            requests.lock().unwrap().push(format!(
                "{line} token={} if_match={}",
                head.contains("authorization: bearer"),
                head.contains("if-match:")
            ));
            let mut extra = String::new();
            let (status, payload): (u16, Vec<u8>) = if line.starts_with("post /token") {
                let body = json!({"access_token": "t", "expires_in": 3600});
                (200, body.to_string().into_bytes())
            } else if line.contains("/shares/u!") {
                (200, shared.to_string().into_bytes())
            } else if line.contains("/content") {
                extra = format!("Location: {base}/download\r\n");
                (302, Vec::new())
            } else if line.starts_with("get /download") {
                (200, file.lock().unwrap().clone())
            } else if line.contains("createuploadsession") {
                let mut left = stale.lock().unwrap();
                if head.contains("if-match:") && *left > 0 {
                    *left -= 1;
                    (412, b"{}".to_vec())
                } else {
                    let body = json!({"uploadUrl": format!("{base}/upload")});
                    (200, body.to_string().into_bytes())
                }
            } else if line.starts_with("put /upload") {
                *file.lock().unwrap() = body;
                let done = json!({"webUrl": "https://contoso.sharepoint.com/open/it"});
                (201, done.to_string().into_bytes())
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

/// A file as the share link answers for it.
pub(crate) fn a_file(name: &str, size: u64) -> Value {
    json!({"id": "i1", "name": name, "eTag": "v1", "size": size,
        "parentReference": {"driveId": "d1"}, "file": {}})
}

/// A folder as the share link answers for it.
pub(crate) fn a_folder(name: &str) -> Value {
    json!({"id": "f1", "name": name, "eTag": "v1", "size": 0,
        "parentReference": {"driveId": "d1"}, "folder": {"childCount": 0}})
}

/// Runs `body` with the account `graph-test` signed in against the pretend Graph.
pub(crate) async fn with_account<T>(fake: &Fake, body: impl std::future::Future<Output = T>) -> T {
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
    let out = body.await;
    std::env::remove_var("LOORS_DATA_DIR");
    out
}
