//! A minimal LSP client: enough to open files, keep them in sync and collect the
//! diagnostics the server publishes.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{oneshot, Notify};

/// Diagnostics a server published for one document.
#[derive(Clone, Debug)]
pub(super) struct Published {
    /// Order of arrival among all publications of this server.
    pub(super) seq: u64,
    pub(super) version: Option<i64>,
    pub(super) items: Vec<Value>,
}

struct Shared {
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Value>>>,
    published: Mutex<HashMap<String, Published>>,
    seq: AtomicU64,
    changed: Notify,
    alive: AtomicBool,
}

struct OpenDoc {
    path: std::path::PathBuf,
    version: i64,
    text: String,
}

pub(super) struct LspClient {
    shared: Arc<Shared>,
    child: Mutex<Option<Child>>,
    next_id: AtomicI64,
    /// Open documents: where they live, the version and the text last sent.
    open: tokio::sync::Mutex<HashMap<String, OpenDoc>>,
    /// The server answers `textDocument/diagnostic` (LSP 3.17 pull diagnostics).
    pulls: AtomicBool,
    pub(super) last_used: Mutex<Instant>,
}

pub(super) fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    // A verbatim Windows path (`\\?\C:\…`) is an ordinary one to the server.
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/");
    let mut out = String::from(if raw.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b':' if out.len() <= 10 => out.push(':'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

async fn write_message(stdin: &tokio::sync::Mutex<ChildStdin>, message: &Value) -> bool {
    let body = message.to_string();
    let mut stdin = stdin.lock().await;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    stdin.write_all(header.as_bytes()).await.is_ok()
        && stdin.write_all(body.as_bytes()).await.is_ok()
        && stdin.flush().await.is_ok()
}

/// One message from the server, or `None` at the end of the stream.
async fn read_message(reader: &mut BufReader<ChildStdout>) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line
            .split_once(':')
            .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        {
            length = value.1.trim().parse::<usize>().ok();
        }
    }
    let length = length?;
    if length > 64 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.ok()?;
    // A message that does not parse is skipped, not fatal.
    Some(serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// What the client answers when the server asks it something.
fn answer_for(method: &str, params: &Value) -> Value {
    match method {
        // One (empty) section per item asked for: the server's defaults apply.
        "workspace/configuration" => {
            let n = params
                .get("items")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Value::Array(vec![Value::Null; n])
        }
        _ => Value::Null,
    }
}

async fn read_loop(shared: Arc<Shared>, stdout: ChildStdout) {
    let mut reader = BufReader::new(stdout);
    while let Some(message) = read_message(&mut reader).await {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (Some(method), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let reply =
                    json!({"jsonrpc": "2.0", "id": id, "result": answer_for(method, &params)});
                write_message(&shared.stdin, &reply).await;
            }
            (Some("textDocument/publishDiagnostics"), None) => {
                let params = &message["params"];
                if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                    let seq = shared.seq.fetch_add(1, Ordering::SeqCst) + 1;
                    let items = params
                        .get("diagnostics")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let version = params.get("version").and_then(Value::as_i64);
                    if let Ok(mut published) = shared.published.lock() {
                        published.insert(
                            normalize_uri(uri),
                            Published {
                                seq,
                                version,
                                items,
                            },
                        );
                    }
                    shared.changed.notify_waiters();
                }
            }
            (None, Some(id)) => {
                let sender = id
                    .as_i64()
                    .and_then(|id| shared.pending.lock().ok()?.remove(&id));
                if let Some(sender) = sender {
                    let _ = sender.send(message);
                }
            }
            _ => {}
        }
    }
    shared.alive.store(false, Ordering::SeqCst);
    if let Ok(mut pending) = shared.pending.lock() {
        pending.clear();
    }
    shared.changed.notify_waiters();
}

/// Servers differ in how they escape a URI; compare them decoded.
fn normalize_uri(uri: &str) -> String {
    let mut out = Vec::with_capacity(uri.len());
    let bytes = uri.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&uri[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&out).into_owned();
    // Windows drive letters come in either case.
    match decoded.strip_prefix("file:///") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => {
            format!("file:///{}", rest[..1].to_ascii_lowercase() + &rest[1..])
        }
        _ => decoded,
    }
}

impl LspClient {
    /// Starts the server and completes the LSP handshake.
    pub(super) async fn start(
        program: &Path,
        args: &[&str],
        root: &Path,
        init_options: Value,
        timeout: Duration,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        crate::process_guard::die_with_app(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        crate::process_guard::bind_to_app_lifetime(&child);
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let shared = Arc::new(Shared {
            stdin: tokio::sync::Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            published: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
            changed: Notify::new(),
            alive: AtomicBool::new(true),
        });
        tokio::spawn(read_loop(shared.clone(), stdout));
        let client = Arc::new(Self {
            shared,
            child: Mutex::new(Some(child)),
            next_id: AtomicI64::new(1),
            open: tokio::sync::Mutex::new(HashMap::new()),
            pulls: AtomicBool::new(false),
            last_used: Mutex::new(Instant::now()),
        });
        let root_uri = file_uri(root);
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workspace".into());
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "loors" },
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "initializationOptions": init_options,
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "diagnostic": { "dynamicRegistration": false },
                    "publishDiagnostics": { "versionSupport": true, "relatedInformation": false }
                },
                "workspace": { "configuration": true, "workspaceFolders": true },
                "window": { "workDoneProgress": false }
            }
        });
        let reply = client.request("initialize", params, timeout).await;
        let Some(reply) = reply.filter(|r| r.get("error").is_none()) else {
            client.shutdown();
            return Err("the language server did not complete its handshake".into());
        };
        let pulls = reply["result"]["capabilities"]
            .get("diagnosticProvider")
            .is_some_and(|p| !p.is_null() && p != &Value::Bool(false));
        client.pulls.store(pulls, Ordering::SeqCst);
        client.notify("initialized", json!({})).await;
        Ok(client)
    }

    pub(super) fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Option<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().ok()?.insert(id, tx);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if !write_message(&self.shared.stdin, &message).await {
            return None;
        }
        tokio::time::timeout(timeout, rx).await.ok()?.ok()
    }

    async fn notify(&self, method: &str, params: Value) -> bool {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        write_message(&self.shared.stdin, &message).await
    }

    /// Sends the file's current text and returns its URI, the version sent and the last
    /// publication before it, to wait for the diagnostics that answer it. Other open files
    /// that changed on disk since (a command, a checkout) are brought up to date first, or
    /// the server would judge this one against stale copies of them.
    pub(super) async fn sync_file(
        &self,
        path: &Path,
        language_id: &str,
        text: &str,
    ) -> Option<(String, i64, u64)> {
        if let Ok(mut used) = self.last_used.lock() {
            *used = Instant::now();
        }
        let uri = file_uri(path);
        let mut open = self.open.lock().await;
        let others: Vec<String> = open.keys().filter(|u| **u != uri).cloned().collect();
        for other in others {
            let Some(doc) = open.get_mut(&other) else {
                continue;
            };
            match tokio::fs::read_to_string(&doc.path).await {
                Ok(now) if now == doc.text => {}
                Ok(now) => {
                    doc.version += 1;
                    let params = json!({
                        "textDocument": { "uri": other, "version": doc.version },
                        "contentChanges": [{ "text": now }]
                    });
                    doc.text = now;
                    self.notify("textDocument/didChange", params).await;
                }
                Err(_) => {
                    open.remove(&other);
                    self.notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": other } }),
                    )
                    .await;
                }
            }
        }
        let before = self.shared.seq.load(Ordering::SeqCst);
        let version = match open.get(&uri) {
            Some(doc) => {
                let next = doc.version + 1;
                let sent = self
                    .notify(
                        "textDocument/didChange",
                        json!({
                            "textDocument": { "uri": uri, "version": next },
                            "contentChanges": [{ "text": text }]
                        }),
                    )
                    .await;
                sent.then_some(next)?
            }
            None => {
                let sent = self
                    .notify(
                        "textDocument/didOpen",
                        json!({
                            "textDocument": {
                                "uri": uri, "languageId": language_id, "version": 1, "text": text
                            }
                        }),
                    )
                    .await;
                sent.then_some(1)?
            }
        };
        open.insert(
            uri.clone(),
            OpenDoc {
                path: path.to_path_buf(),
                version,
                text: text.to_string(),
            },
        );
        drop(open);
        self.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": uri } }),
        )
        .await;
        Some((uri, version, before))
    }

    /// Asks the server for the file's diagnostics, when it answers such requests; `None`
    /// when it does not, so the caller waits for what it publishes instead.
    pub(super) async fn pull_diagnostics(
        &self,
        uri: &str,
        timeout: Duration,
    ) -> Option<Vec<Value>> {
        if !self.pulls.load(Ordering::SeqCst) {
            return None;
        }
        let reply = self
            .request(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri } }),
                timeout,
            )
            .await?;
        let result = reply.get("result")?;
        // A full report carries `items`; "unchanged" cannot happen without a result id.
        result.get("items").and_then(Value::as_array).cloned()
    }

    /// The diagnostics published for `uri` after publication `after`, once they have
    /// settled; `None` if none arrived in time.
    pub(super) async fn diagnostics(
        &self,
        uri: &str,
        version: i64,
        after: u64,
        timeout: Duration,
    ) -> Option<Vec<Value>> {
        let key = normalize_uri(uri);
        let deadline = tokio::time::Instant::now() + timeout;
        // Some servers publish twice in quick succession (a fast pass, then the full
        // one); wait this long after the last publication for another.
        let settle = Duration::from_millis(400);
        let mut latest: Option<Published> = None;
        loop {
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let current = self
                .shared
                .published
                .lock()
                .ok()
                .and_then(|p| p.get(&key).cloned())
                .filter(|p| p.seq > after && p.version.is_none_or(|v| v >= version));
            if let Some(found) = current {
                if latest.as_ref().is_none_or(|l| l.seq != found.seq) {
                    latest = Some(found);
                }
            }
            if !self.is_alive() {
                return latest.map(|p| p.items);
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return latest.map(|p| p.items);
            }
            let wait = if latest.is_some() {
                settle.min(deadline - now)
            } else {
                deadline - now
            };
            if tokio::time::timeout(wait, notified).await.is_err() && latest.is_some() {
                return latest.map(|p| p.items);
            }
        }
    }

    pub(super) fn shutdown(&self) {
        self.shared.alive.store(false, Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().ok().and_then(|mut c| c.take()) {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.get_mut().ok().and_then(Option::take) {
            let _ = child.start_kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_escaped_and_compare_decoded() {
        assert_eq!(
            file_uri(Path::new("/home/a b/x.rs")),
            "file:///home/a%20b/x.rs"
        );
        assert_eq!(file_uri(Path::new("C:\\src\\x.rs")), "file:///C:/src/x.rs");
        assert_eq!(
            normalize_uri("file:///home/a%20b/x.rs"),
            normalize_uri(&file_uri(Path::new("/home/a b/x.rs")))
        );
        assert_eq!(
            normalize_uri("file:///C%3A/src/x.rs"),
            normalize_uri("file:///c:/src/x.rs")
        );
    }

    #[test]
    fn configuration_requests_get_one_empty_section_per_item() {
        let params = json!({"items": [{"section": "python"}, {"section": "python.analysis"}]});
        assert_eq!(
            answer_for("workspace/configuration", &params),
            json!([null, null])
        );
        assert_eq!(
            answer_for("client/registerCapability", &json!({})),
            Value::Null
        );
    }
}
