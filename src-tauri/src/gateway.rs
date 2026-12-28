//! HTTP gateway: one place that speaks HTTP/1.1 to clients (built on `hyper`).
//!
//! The gateway owns everything protocol-shaped: header and body limits, request-smuggling
//! defences (hyper refuses `Transfer-Encoding` together with `Content-Length`), duplicate
//! security headers, timeouts, keep-alive limits and streaming responses. Handlers only see a
//! [`ParsedRequest`] and return a [`Reply`].

use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full, Limited, StreamBody};
use hyper::body::Frame;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_MERGED_HEADER_BYTES: usize = 16 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// Chunks of a streamed response wait this long for a slow reader before the stream is dropped.
pub const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_KEEP_ALIVE_REQUESTS: usize = 64;
/// How long a listener waits after failing to accept a connection.
pub const ACCEPT_RETRY_PAUSE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub keep_alive: bool,
}

/// What the handler knows about the connection a request arrived on.
#[derive(Debug, Clone, Copy)]
pub struct ConnInfo {
    pub peer: Option<SocketAddr>,
    pub local: SocketAddr,
    /// False on the last request the gateway will serve on this connection.
    pub can_keep_alive: bool,
}

pub enum ReplyBody {
    Full(Vec<u8>),
    /// Chunks written as they arrive (Server-Sent Events); the stream ends when the sender drops.
    Stream(mpsc::Receiver<Vec<u8>>),
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: ReplyBody,
    pub close: bool,
}

impl Reply {
    /// A JSON answer that closes the connection (used by webhook listeners).
    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![
                (
                    "content-type".into(),
                    "application/json; charset=utf-8".into(),
                ),
                ("cache-control".into(), "no-store".into()),
            ],
            body: ReplyBody::Full(serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec())),
            close: true,
        }
    }
}

impl Default for Reply {
    fn default() -> Self {
        Self {
            status: 500,
            headers: Vec::new(),
            body: ReplyBody::Full(Vec::new()),
            close: true,
        }
    }
}

type GwBody = BoxBody<Bytes, Infallible>;

fn singleton_security_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "authorization"
            | "transfer-encoding"
            | "origin"
            | "sec-fetch-site"
    )
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn plain_reply(status: u16, message: &str) -> Reply {
    Reply {
        status,
        headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
        body: ReplyBody::Full(message.as_bytes().to_vec()),
        close: true,
    }
}

type RequestHead = (String, String, HashMap<String, String>);

/// Headers, target and query checks that the handlers rely on. `Err` carries the status to answer with.
pub(crate) fn parse_head(
    parts: &hyper::http::request::Parts,
) -> Result<RequestHead, (u16, &'static str)> {
    let target = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("");
    if parts.uri.scheme().is_some() || parts.uri.authority().is_some() || !target.starts_with('/') {
        return Err((400, "Invalid request target"));
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    for (name, value) in &parts.headers {
        let key = name.as_str().to_ascii_lowercase();
        let val = value
            .to_str()
            .map_err(|_| (400, "Invalid header value"))?
            .trim()
            .to_string();
        match headers.get_mut(&key) {
            Some(_) if singleton_security_header(&key) => return Err((400, "Duplicate header")),
            Some(existing) => {
                if existing.len().saturating_add(val.len()).saturating_add(2)
                    > MAX_MERGED_HEADER_BYTES
                {
                    return Err((431, "Header too large"));
                }
                existing.push_str(", ");
                existing.push_str(&val);
            }
            None => {
                headers.insert(key, val);
            }
        }
    }
    // Both framings at once is how requests get smuggled past a proxy: refuse it outright.
    if headers.contains_key("transfer-encoding")
        && (headers.contains_key("content-length")
            || !headers["transfer-encoding"].eq_ignore_ascii_case("chunked"))
    {
        return Err((400, "Ambiguous request framing"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut seen = std::collections::HashSet::new();
    for pair in query.split('&') {
        if let Some((k, _)) = pair.split_once('=') {
            if !seen.insert(url_decode(k)) {
                return Err((400, "Duplicate query parameter"));
            }
        }
    }
    Ok((parts.method.as_str().to_string(), path.to_string(), headers))
}

fn keep_alive_requested(version: hyper::Version, headers: &HashMap<String, String>) -> bool {
    let connection = headers.get("connection").map(|s| s.to_ascii_lowercase());
    let has = |token: &str| {
        connection
            .as_deref()
            .is_some_and(|v| v.split(',').any(|p| p.trim() == token))
    };
    if version == hyper::Version::HTTP_10 {
        has("keep-alive")
    } else {
        !has("close")
    }
}

fn into_response(reply: Reply) -> Response<GwBody> {
    let mut builder = Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if reply.close {
        builder = builder.header("connection", "close");
    }
    let body: GwBody = match reply.body {
        ReplyBody::Full(bytes) => Full::new(Bytes::from(bytes)).boxed(),
        ReplyBody::Stream(rx) => {
            let frames = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv()
                    .await
                    .map(|chunk| (Ok::<_, Infallible>(Frame::data(Bytes::from(chunk))), rx))
            });
            StreamBody::new(frames).boxed()
        }
    };
    builder
        .body(body)
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()))
}

/// Serves HTTP/1.1 on one accepted connection until it closes, calling `handler` per request.
pub async fn serve_connection<H, Fut>(stream: TcpStream, handler: H) -> std::io::Result<()>
where
    H: Fn(ParsedRequest, ConnInfo) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Reply> + Send + 'static,
{
    serve_connection_limited(stream, MAX_BODY_BYTES, handler).await
}

/// Like [`serve_connection`] with a smaller request body limit (413 beyond it).
pub async fn serve_connection_limited<H, Fut>(
    stream: TcpStream,
    max_body: usize,
    handler: H,
) -> std::io::Result<()>
where
    H: Fn(ParsedRequest, ConnInfo) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Reply> + Send + 'static,
{
    let local = stream.local_addr()?;
    let peer = stream.peer_addr().ok();
    let served = Arc::new(AtomicUsize::new(0));
    let service = service_fn(move |request: Request<hyper::body::Incoming>| {
        let handler = handler.clone();
        let served = served.clone();
        async move {
            let index = served.fetch_add(1, Ordering::Relaxed);
            let (parts, body) = request.into_parts();
            let (method, path, headers) = match parse_head(&parts) {
                Ok(head) => head,
                Err((status, message)) => {
                    return Ok::<_, Infallible>(into_response(plain_reply(status, message)))
                }
            };
            let declared: Option<usize> =
                headers.get("content-length").and_then(|v| v.parse().ok());
            if declared.is_some_and(|n| n > max_body) {
                return Ok(into_response(plain_reply(413, "Request body too large")));
            }
            let collected =
                tokio::time::timeout(BODY_READ_TIMEOUT, Limited::new(body, max_body).collect())
                    .await;
            let body = match collected {
                Ok(Ok(collected)) => collected.to_bytes().to_vec(),
                Ok(Err(_)) => return Ok(into_response(plain_reply(413, "Request body rejected"))),
                Err(_) => return Ok(into_response(plain_reply(408, "Request timed out"))),
            };
            let can_keep_alive = keep_alive_requested(parts.version, &headers)
                && index + 1 < MAX_KEEP_ALIVE_REQUESTS;
            let request = ParsedRequest {
                method,
                path,
                headers,
                body,
                keep_alive: can_keep_alive,
            };
            let reply = handler(
                request,
                ConnInfo {
                    peer,
                    local,
                    can_keep_alive,
                },
            )
            .await;
            Ok(into_response(reply))
        }
    });
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT)
        .max_buf_size(MAX_HEADER_BYTES)
        .keep_alive(true);
    http.serve_connection(TokioIo::new(stream), service)
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))
}
