//! The IMAP and SMTP conversations, with their limits and timeouts.

use super::mime::{
    decode_rfc2047, inbound_message_id, parse_headers, parse_rfc5322_email, split_headers_and_body,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

pub(super) const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
pub(super) const MAX_TOTAL_ATTACHMENTS_BYTES: usize = 25 * 1024 * 1024;
pub(super) const EMAIL_IO_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}
pub(super) type BoxStream = Box<dyn AsyncStream>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    /// OAuth connection id (XOAUTH2) used instead of the password when set.
    #[serde(default)]
    pub connection: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// "implicit" (465), "starttls" (587), or "none" (loopback/testing)
    pub tls_mode: String,
    pub username: String,
    pub password: String,
    /// OAuth connection id (XOAUTH2) used instead of the password when set.
    #[serde(default)]
    pub connection: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundEmail {
    pub uid: Option<u32>,
    pub message_id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub body: String,
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct OutboundEmail {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub html: bool,
    pub in_reply_to: Option<String>,
    pub attachment_paths: Vec<PathBuf>,
}

pub fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim().trim_matches(|c| c == '[' || c == ']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn validate_no_crlf(value: &str, label: &str) -> Result<(), String> {
    if value.contains('\r') || value.contains('\n') || value.contains('\0') {
        return Err(format!("{label} contains invalid control characters"));
    }
    Ok(())
}

pub fn extract_bare_email(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.rfind('<') {
        if let Some(end) = trimmed[start + 1..].find('>') {
            return trimmed[start + 1..start + 1 + end].trim().to_string();
        }
    }
    trimmed.to_string()
}

pub fn sanitize_attachment_filename(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "attachment.bin".to_string()
    } else if trimmed.len() > 120 {
        trimmed.chars().take(120).collect()
    } else {
        trimmed.to_string()
    }
}

pub fn save_attachment_bytes(
    attachment_dir: &Path,
    workspace_root: &Path,
    raw_filename: &str,
    bytes: &[u8],
) -> Result<String, String> {
    if crate::tools::commands::isolated_tools_required() {
        return Err("Direct attachment writes disabled in isolated tools mode".into());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "Attachment '{}' exceeds {} MiB limit",
            raw_filename,
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        ));
    }
    let relative_dir = attachment_dir
        .strip_prefix(workspace_root)
        .map_err(|_| "Attachment directory outside workspace")?;
    let dir = crate::tools::resolve_safe_path(
        &workspace_root.to_string_lossy(),
        &relative_dir.to_string_lossy(),
    )?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = sanitize_attachment_filename(raw_filename);
    let path = Path::new(&name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut temp, bytes).map_err(|e| e.to_string())?;
    for index in 0..=999 {
        let candidate = if index == 0 {
            name.clone()
        } else {
            format!("{stem}_{index}{ext}")
        };
        match temp.persist_noclobber(dir.join(&candidate)) {
            Ok(_) => {
                return Ok(relative_dir
                    .join(candidate)
                    .to_string_lossy()
                    .replace('\\', "/"))
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(e.error.to_string()),
        }
    }
    Err(format!("Too many attachments named '{name}'"))
}

pub(super) async fn connect_tcp_or_tls(
    host: &str,
    port: u16,
    use_tls: bool,
) -> Result<BoxStream, String> {
    let addr = format!("{}:{}", host.trim(), port);
    let tcp = tokio::time::timeout(EMAIL_IO_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("Connection timed out connecting to {addr}"))?
        .map_err(|e| format!("Failed to connect to {addr}: {e}"))?;
    if !use_tls {
        return Ok(Box::new(tcp));
    }
    let tls_conn = native_tls::TlsConnector::new()
        .map_err(|e| format!("Failed to initialize TLS connector: {e}"))?;
    let connector = tokio_native_tls::TlsConnector::from(tls_conn);
    let tls_stream = tokio::time::timeout(EMAIL_IO_TIMEOUT, connector.connect(host.trim(), tcp))
        .await
        .map_err(|_| format!("TLS handshake timed out with {addr}"))?
        .map_err(|e| format!("TLS handshake failed with {addr}: {e}"))?;
    Ok(Box::new(tls_stream))
}

pub(super) fn imap_quote(val: &str) -> Result<String, String> {
    validate_no_crlf(val, "IMAP field")?;
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

pub(super) async fn read_mail_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<String, String> {
    let mut line = String::new();
    tokio::time::timeout(
        EMAIL_IO_TIMEOUT,
        reader.take(1024 * 1024).read_line(&mut line),
    )
    .await
    .map_err(|_| "Mail server timed out")?
    .map_err(|e| e.to_string())?;
    if !line.ends_with('\n') {
        return Err("Incomplete or oversized mail server response".into());
    }
    Ok(line)
}

pub(super) async fn read_imap_line_with_literals<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<(String, Vec<Vec<u8>>), String> {
    let mut line = read_mail_line(reader).await?;
    let mut literal_bytes = 0usize;
    let mut literals = Vec::new();
    loop {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(open) = trimmed.rfind('{') {
            if let Some(close) = trimmed[open + 1..].find('}') {
                if open + 1 + close + 1 == trimmed.len() {
                    if let Ok(len) = trimmed[open + 1..open + 1 + close].parse::<usize>() {
                        literal_bytes = literal_bytes.saturating_add(len);
                        if literals.len() >= 128 || literal_bytes > 32 * 1024 * 1024 {
                            return Err("IMAP literal exceeds 32 MiB".into());
                        }
                        let mut buf = vec![0u8; len];
                        tokio::time::timeout(EMAIL_IO_TIMEOUT, reader.read_exact(&mut buf))
                            .await
                            .map_err(|_| "IMAP literal read timed out".to_string())?
                            .map_err(|e| format!("IMAP literal read error: {e}"))?;
                        literals.push(buf);
                        let tail = read_mail_line(reader).await?;
                        line.push_str(&tail);
                        continue;
                    }
                }
            }
        }
        break;
    }
    Ok((line, literals))
}

pub(super) async fn read_imap_tagged_response<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    tag: &str,
) -> Result<(Vec<String>, Vec<Vec<u8>>), String> {
    let mut lines = Vec::new();
    let mut all_literals = Vec::new();
    let mut response_bytes: usize = 0;
    let ok_prefix = format!("{tag} OK");
    let no_prefix = format!("{tag} NO");
    let bad_prefix = format!("{tag} BAD");

    loop {
        let (line, lits) = read_imap_line_with_literals(reader).await?;
        response_bytes =
            response_bytes.saturating_add(line.len() + lits.iter().map(Vec::len).sum::<usize>());
        if lines.len() >= 65536 || response_bytes > 34 * 1024 * 1024 {
            return Err("IMAP response too large".into());
        }
        all_literals.extend(lits);
        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
        if trimmed.starts_with(&ok_prefix) {
            lines.push(trimmed);
            return Ok((lines, all_literals));
        }
        if trimmed.starts_with(&no_prefix) || trimmed.starts_with(&bad_prefix) {
            return Err(format!("IMAP command failed: {trimmed}"));
        }
        lines.push(trimmed);
    }
}

pub(super) async fn send_imap_command<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: &str,
    command: &str,
) -> Result<(), String> {
    let msg = format!("{tag} {command}\r\n");
    tokio::time::timeout(EMAIL_IO_TIMEOUT, writer.write_all(msg.as_bytes()))
        .await
        .map_err(|_| "IMAP write timed out".to_string())?
        .map_err(|e| format!("IMAP write error: {e}"))?;
    tokio::time::timeout(EMAIL_IO_TIMEOUT, writer.flush())
        .await
        .map_err(|_| "IMAP flush timed out".to_string())?
        .map_err(|e| format!("IMAP flush error: {e}"))?;
    Ok(())
}

/// The SASL XOAUTH2 initial response: `user=<u>^Aauth=Bearer <token>^A^A`, base64.
pub(super) fn xoauth2_initial_response(username: &str, token: &str) -> Result<String, String> {
    for (value, label) in [(username, "username"), (token, "access token")] {
        if value.is_empty() || value.contains(['\r', '\n', '\u{1}', '\0']) {
            return Err(format!("Invalid {label} for XOAUTH2"));
        }
    }
    Ok(BASE64.encode(format!("user={username}\u{1}auth=Bearer {token}\u{1}\u{1}").as_bytes()))
}

/// LOGIN with a password, or AUTHENTICATE XOAUTH2 with the OAuth connection's token.
pub(super) async fn imap_login<S: AsyncRead + AsyncWrite + Unpin>(
    reader: &mut BufReader<S>,
    tag: &str,
    cfg: &ImapConfig,
) -> Result<(), String> {
    if cfg.connection.trim().is_empty() {
        let cmd = format!(
            "LOGIN {} {}",
            imap_quote(&cfg.username)?,
            imap_quote(&cfg.password)?
        );
        send_imap_command(reader.get_mut(), tag, &cmd).await?;
        read_imap_tagged_response(reader, tag).await?;
        return Ok(());
    }
    let token =
        crate::connections::access_token_for_host(cfg.connection.trim(), cfg.host.trim()).await?;
    let initial = xoauth2_initial_response(cfg.username.trim(), &token)?;
    send_imap_command(
        reader.get_mut(),
        tag,
        &format!("AUTHENTICATE XOAUTH2 {initial}"),
    )
    .await?;
    let ok = format!("{tag} OK");
    for _ in 0..8 {
        let (line, _) = read_imap_line_with_literals(reader).await?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.starts_with(&ok) {
            return Ok(());
        }
        if line.starts_with('+') {
            // The server reports why it refused the token and waits for an empty line.
            let writer = reader.get_mut();
            writer
                .write_all(b"\r\n")
                .await
                .map_err(|e| format!("IMAP write error: {e}"))?;
            writer
                .flush()
                .await
                .map_err(|e| format!("IMAP flush error: {e}"))?;
            continue;
        }
        if line.starts_with(&format!("{tag} NO")) || line.starts_with(&format!("{tag} BAD")) {
            crate::connections::invalidate(cfg.connection.trim()).await;
            return Err(format!("IMAP XOAUTH2 failed: {line}"));
        }
    }
    Err("IMAP XOAUTH2 did not complete".into())
}

fn check_imap_config(cfg: &ImapConfig) -> Result<(), String> {
    if cfg.host.trim().is_empty()
        || cfg.username.trim().is_empty()
        || (cfg.password.is_empty() && cfg.connection.is_empty())
    {
        return Err(
            "IMAP configuration requires host, username, and a password or an OAuth connection"
                .into(),
        );
    }
    if !cfg.tls && !is_loopback_host(&cfg.host) {
        return Err("Remote IMAP connections must use TLS".into());
    }
    Ok(())
}

/// Connects, reads the greeting and signs in, with the tag `A0001`.
async fn open_imap(cfg: &ImapConfig) -> Result<BufReader<Box<dyn AsyncStream>>, String> {
    let stream = connect_tcp_or_tls(&cfg.host, cfg.port, cfg.tls).await?;
    let mut reader = BufReader::new(stream);
    let (greeting, _) = read_imap_line_with_literals(&mut reader).await?;
    let greeting = greeting.trim();
    let signed_in = greeting.starts_with("* PREAUTH");
    if !signed_in && !greeting.starts_with("* OK") {
        return Err(format!("Unexpected IMAP greeting: {greeting}"));
    }
    if !signed_in {
        imap_login(&mut reader, "A0001", cfg).await?;
    }
    Ok(reader)
}

/// One part of a message (`HEADER`, or all of it when empty), without marking it as read.
async fn fetch_imap_part<S: AsyncRead + AsyncWrite + Unpin>(
    reader: &mut BufReader<S>,
    tag: &str,
    uid: u32,
    part: &str,
) -> Result<Option<Vec<u8>>, String> {
    let command = format!("UID FETCH {uid} (BODY.PEEK[{part}])");
    send_imap_command(reader.get_mut(), tag, &command).await?;
    let (_, literals) = read_imap_tagged_response(reader, tag).await?;
    Ok(literals.into_iter().next())
}

/// Which messages to read, and where their attachments go.
pub struct ImapFetch<'a> {
    pub mailbox: &'a str,
    /// An IMAP search, such as `UNSEEN`.
    pub search_query: &'a str,
    pub max_messages: usize,
    pub mark_seen: bool,
    pub attachment_dir: &'a Path,
    /// The folder the attachments may not leave.
    pub workspace_root: &'a Path,
}

/// Reads messages. With `poll_cursor`, only those after it, and it moves on past the ones seen.
/// `accept` gets the sender and the message id: what it refuses is not downloaded.
pub async fn fetch_imap_messages(
    cfg: &ImapConfig,
    fetch: ImapFetch<'_>,
    poll_cursor: Option<&mut u32>,
    accept: impl Fn(&str, &str) -> bool,
) -> Result<Vec<InboundEmail>, String> {
    let ImapFetch {
        mailbox,
        search_query,
        max_messages,
        mark_seen,
        attachment_dir,
        workspace_root,
    } = fetch;
    check_imap_config(cfg)?;
    validate_no_crlf(mailbox, "IMAP mailbox")?;
    validate_no_crlf(search_query, "IMAP search query")?;

    let mut reader = open_imap(cfg).await?;
    // The first one was for signing in.
    let mut seq = 2u32;
    let mut next_tag = || {
        let t = format!("A{seq:04}");
        seq += 1;
        t
    };

    // SELECT mailbox
    let mb = if mailbox.trim().is_empty() {
        "INBOX"
    } else {
        mailbox.trim()
    };
    let tag = next_tag();
    send_imap_command(
        reader.get_mut(),
        &tag,
        &format!("SELECT {}", imap_quote(mb)?),
    )
    .await?;
    read_imap_tagged_response(&mut reader, &tag).await?;

    // UID SEARCH
    let query = if search_query.trim().is_empty() {
        "UNSEEN"
    } else {
        search_query.trim()
    };
    let tag = next_tag();
    send_imap_command(reader.get_mut(), &tag, &format!("UID SEARCH {query}")).await?;
    let (search_lines, _) = read_imap_tagged_response(&mut reader, &tag).await?;

    let mut uids: Vec<u32> = Vec::new();
    for line in &search_lines {
        if let Some(rest) = line.strip_prefix("* SEARCH") {
            for tok in rest.split_whitespace() {
                if let Ok(uid) = tok.parse::<u32>() {
                    uids.push(uid);
                }
            }
        }
    }
    let limit = max_messages.clamp(1, 50);
    uids.sort_unstable();
    if let Some(cursor) = poll_cursor.as_deref() {
        let next = uids.partition_point(|uid| uid <= cursor);
        if next < uids.len() {
            uids.drain(..next);
        }
        uids.truncate(limit);
    } else if uids.len() > limit {
        uids = uids[uids.len() - limit..].to_vec();
    }

    let last_uid = uids.last().copied();
    let mut results = Vec::new();
    for uid in uids {
        // Read without marking: only what is accepted is marked as read, further down.
        let (header_tag, tag) = (next_tag(), next_tag());
        let fetched = async {
            // A poll finds the same refused messages every time: their headers are enough to
            // leave them out. Without a Message-ID the whole message is needed to recognise it.
            if poll_cursor.is_some() {
                let head = fetch_imap_part(&mut reader, &header_tag, uid, "HEADER").await?;
                let headers = parse_headers(split_headers_and_body(&head.unwrap_or_default()).0);
                let from = headers.get("from").map(|s| decode_rfc2047(s));
                let id = headers.get("message-id").map(|s| s.trim());
                if let Some(id) = id.filter(|id| !id.is_empty()) {
                    if !accept(&from.unwrap_or_default(), id) {
                        return Ok(None);
                    }
                }
            }
            fetch_imap_part(&mut reader, &tag, uid, "").await
        }
        .await;
        let message = match fetched {
            Ok(message) => message,
            Err(reason) => {
                // One message that cannot be read (too large, for example) must not hold back
                // the others: the next poll goes on after it. The connection is no longer usable.
                let Some(cursor) = poll_cursor else {
                    return Err(reason);
                };
                *cursor = uid;
                if results.is_empty() {
                    return Err(format!("message {uid} could not be read: {reason}"));
                }
                log::warn!("message {uid} could not be read: {reason}");
                return Ok(results);
            }
        };
        if let Some(raw_bytes) = message {
            let msg_dir = attachment_dir.join(format!("uid_{uid}"));
            let headers = parse_headers(split_headers_and_body(&raw_bytes).0);
            let from = headers
                .get("from")
                .map(|s| decode_rfc2047(s))
                .unwrap_or_default();
            if !accept(&from, &inbound_message_id(&headers, &raw_bytes)) {
                continue;
            }
            let mut parsed = parse_rfc5322_email(&raw_bytes, &msg_dir, workspace_root)?;
            parsed.uid = Some(uid);
            results.push(parsed);
            if mark_seen {
                let tag = next_tag();
                let command = format!("UID STORE {uid} +FLAGS.SILENT (\\Seen)");
                let marked = async {
                    send_imap_command(reader.get_mut(), &tag, &command).await?;
                    read_imap_tagged_response(&mut reader, &tag).await
                }
                .await;
                if let Err(reason) = marked {
                    log::warn!("message {uid} could not be marked as read: {reason}");
                }
            }
        }
    }

    let tag = next_tag();
    let _ = send_imap_command(reader.get_mut(), &tag, "LOGOUT").await;
    let _ = read_imap_tagged_response(&mut reader, &tag).await;

    if let (Some(cursor), Some(uid)) = (poll_cursor, last_uid) {
        *cursor = uid;
    }
    Ok(results)
}

pub async fn append_imap_draft(
    cfg: &ImapConfig,
    drafts_mailbox: &str,
    raw_rfc5322: &[u8],
) -> Result<(), String> {
    check_imap_config(cfg)?;
    let mb = if drafts_mailbox.trim().is_empty() {
        "Drafts"
    } else {
        drafts_mailbox.trim()
    };
    validate_no_crlf(mb, "Drafts mailbox")?;

    let mut reader = open_imap(cfg).await?;
    let append_cmd = format!(
        "APPEND {} (\\Draft) {{{}}}",
        imap_quote(mb)?,
        raw_rfc5322.len()
    );
    send_imap_command(reader.get_mut(), "A0002", &append_cmd).await?;

    let (cont, _) = read_imap_line_with_literals(&mut reader).await?;
    if !cont.trim_start().starts_with('+') {
        return Err(format!(
            "IMAP server rejected APPEND continuation: {}",
            cont.trim()
        ));
    }

    tokio::time::timeout(EMAIL_IO_TIMEOUT, reader.get_mut().write_all(raw_rfc5322))
        .await
        .map_err(|_| "IMAP APPEND write timed out".to_string())?
        .map_err(|e| format!("IMAP APPEND write error: {e}"))?;
    tokio::time::timeout(EMAIL_IO_TIMEOUT, reader.get_mut().write_all(b"\r\n"))
        .await
        .map_err(|_| "IMAP APPEND CRLF timed out".to_string())?
        .map_err(|e| format!("IMAP APPEND CRLF error: {e}"))?;
    tokio::time::timeout(EMAIL_IO_TIMEOUT, reader.get_mut().flush())
        .await
        .map_err(|_| "IMAP APPEND flush timed out".to_string())?
        .map_err(|e| format!("IMAP APPEND flush error: {e}"))?;

    read_imap_tagged_response(&mut reader, "A0002").await?;
    let _ = send_imap_command(reader.get_mut(), "A0003", "LOGOUT").await;
    Ok(())
}

pub(super) async fn read_smtp_response<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<(u16, String), String> {
    let mut full = String::new();
    let mut code: u16;
    loop {
        let line = read_mail_line(reader).await?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        code = trimmed
            .get(..3)
            .and_then(|s| s.parse().ok())
            .ok_or("Malformed SMTP status")?;
        if full.len() + trimmed.len() > 1024 * 1024 {
            return Err("SMTP response too large".into());
        }
        if !full.is_empty() {
            full.push('\n');
        }
        full.push_str(trimmed);
        if trimmed.len() < 4 || trimmed.as_bytes()[3] != b'-' {
            break;
        }
    }
    Ok((code, full))
}

pub(super) async fn write_smtp_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    line: &str,
) -> Result<(), String> {
    let payload = format!("{line}\r\n");
    tokio::time::timeout(EMAIL_IO_TIMEOUT, writer.write_all(payload.as_bytes()))
        .await
        .map_err(|_| "SMTP write timed out".to_string())?
        .map_err(|e| format!("SMTP write error: {e}"))?;
    tokio::time::timeout(EMAIL_IO_TIMEOUT, writer.flush())
        .await
        .map_err(|_| "SMTP flush timed out".to_string())?
        .map_err(|e| format!("SMTP flush error: {e}"))?;
    Ok(())
}
