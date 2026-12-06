use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const MAX_TOTAL_ATTACHMENTS_BYTES: usize = 25 * 1024 * 1024;
const EMAIL_IO_TIMEOUT: Duration = Duration::from_secs(30);

trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}
type BoxStream = Box<dyn AsyncStream>;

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

fn validate_no_crlf(value: &str, label: &str) -> Result<(), String> {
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

async fn connect_tcp_or_tls(host: &str, port: u16, use_tls: bool) -> Result<BoxStream, String> {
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

fn imap_quote(val: &str) -> Result<String, String> {
    validate_no_crlf(val, "IMAP field")?;
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

async fn read_mail_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Result<String, String> {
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

async fn read_imap_line_with_literals<R: AsyncRead + Unpin>(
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

async fn read_imap_tagged_response<R: AsyncRead + Unpin>(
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

async fn send_imap_command<W: AsyncWrite + Unpin>(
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
fn xoauth2_initial_response(username: &str, token: &str) -> Result<String, String> {
    for (value, label) in [(username, "username"), (token, "access token")] {
        if value.is_empty() || value.contains(['\r', '\n', '\u{1}', '\0']) {
            return Err(format!("Invalid {label} for XOAUTH2"));
        }
    }
    Ok(BASE64.encode(format!("user={username}\u{1}auth=Bearer {token}\u{1}\u{1}").as_bytes()))
}

/// LOGIN with a password, or AUTHENTICATE XOAUTH2 with the OAuth connection's token.
async fn imap_login<S: AsyncRead + AsyncWrite + Unpin>(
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

#[allow(clippy::too_many_arguments)]
pub async fn fetch_imap_messages(
    cfg: &ImapConfig,
    mailbox: &str,
    search_query: &str,
    max_messages: usize,
    mark_seen: bool,
    attachment_dir: &Path,
    workspace_root: &Path,
    poll_cursor: Option<&mut u32>,
    accept: impl Fn(&str, &str) -> bool,
) -> Result<Vec<InboundEmail>, String> {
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
    validate_no_crlf(mailbox, "IMAP mailbox")?;
    validate_no_crlf(search_query, "IMAP search query")?;

    let stream = connect_tcp_or_tls(&cfg.host, cfg.port, cfg.tls).await?;
    let mut reader = BufReader::new(stream);

    // Server greeting
    let (greeting, _) = read_imap_line_with_literals(&mut reader).await?;
    if !greeting.trim_start().starts_with("* OK") && !greeting.trim_start().starts_with("* PREAUTH")
    {
        return Err(format!("Unexpected IMAP greeting: {}", greeting.trim()));
    }

    let mut seq = 1u32;
    let mut next_tag = || {
        let t = format!("A{seq:04}");
        seq += 1;
        t
    };

    // LOGIN
    if !greeting.trim_start().starts_with("* PREAUTH") {
        let tag = next_tag();
        imap_login(&mut reader, &tag, cfg).await?;
    }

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

    let fetch_item = if mark_seen { "BODY[]" } else { "BODY.PEEK[]" };
    let last_uid = uids.last().copied();
    let mut results = Vec::new();
    for uid in uids {
        let tag = next_tag();
        send_imap_command(
            reader.get_mut(),
            &tag,
            &format!("UID FETCH {uid} ({fetch_item})"),
        )
        .await?;
        let (_, literals) = read_imap_tagged_response(&mut reader, &tag).await?;
        if let Some(raw_bytes) = literals.into_iter().next() {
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
    let mb = if drafts_mailbox.trim().is_empty() {
        "Drafts"
    } else {
        drafts_mailbox.trim()
    };
    validate_no_crlf(mb, "Drafts mailbox")?;

    let stream = connect_tcp_or_tls(&cfg.host, cfg.port, cfg.tls).await?;
    let mut reader = BufReader::new(stream);

    let (greeting, _) = read_imap_line_with_literals(&mut reader).await?;
    if !greeting.trim_start().starts_with("* OK") && !greeting.trim_start().starts_with("* PREAUTH")
    {
        return Err(format!("Unexpected IMAP greeting: {}", greeting.trim()));
    }

    if !greeting.trim_start().starts_with("* PREAUTH") {
        imap_login(&mut reader, "A0001", cfg).await?;
    }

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

async fn read_smtp_response<R: AsyncRead + Unpin>(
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

async fn write_smtp_line<W: AsyncWrite + Unpin>(writer: &mut W, line: &str) -> Result<(), String> {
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

pub async fn send_smtp_email(
    cfg: &SmtpConfig,
    email: &OutboundEmail,
    raw_rfc5322: &[u8],
) -> Result<String, String> {
    if cfg.host.trim().is_empty() {
        return Err("SMTP host is required".into());
    }
    if email.from.trim().is_empty() || email.to.is_empty() {
        return Err("Email requires non-empty 'from' and at least one 'to' recipient".into());
    }
    let mode = cfg.tls_mode.trim().to_ascii_lowercase();
    let implicit_tls = mode == "implicit" || (mode.is_empty() && cfg.port == 465);
    let use_starttls =
        mode == "starttls" || (mode.is_empty() && cfg.port != 465 && !is_loopback_host(&cfg.host));
    if !implicit_tls && !use_starttls && !is_loopback_host(&cfg.host) {
        return Err("Remote SMTP connections must use TLS or STARTTLS".into());
    }

    let addr = format!("{}:{}", cfg.host.trim(), cfg.port);
    let tcp = tokio::time::timeout(EMAIL_IO_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("SMTP connection timed out to {addr}"))?
        .map_err(|e| format!("Failed to connect to SMTP {addr}: {e}"))?;

    let stream: BoxStream = if implicit_tls {
        let tls_conn = native_tls::TlsConnector::new()
            .map_err(|e| format!("Failed to initialize TLS: {e}"))?;
        let connector = tokio_native_tls::TlsConnector::from(tls_conn);
        let tls_stream =
            tokio::time::timeout(EMAIL_IO_TIMEOUT, connector.connect(cfg.host.trim(), tcp))
                .await
                .map_err(|_| "SMTP TLS handshake timed out".to_string())?
                .map_err(|e| format!("SMTP TLS handshake failed: {e}"))?;
        Box::new(tls_stream)
    } else {
        Box::new(tcp)
    };

    let mut reader = BufReader::new(stream);
    let (code, msg) = read_smtp_response(&mut reader).await?;
    if code != 220 {
        return Err(format!("SMTP greeting rejected ({code}): {msg}"));
    }

    write_smtp_line(reader.get_mut(), "EHLO loors.local").await?;
    let (code, msg) = read_smtp_response(&mut reader).await?;
    if code != 250 {
        return Err(format!("SMTP EHLO failed ({code}): {msg}"));
    }

    if use_starttls {
        write_smtp_line(reader.get_mut(), "STARTTLS").await?;
        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 220 {
            return Err(format!("SMTP STARTTLS rejected ({code}): {msg}"));
        }
        let inner = reader.into_inner();
        let tls_conn = native_tls::TlsConnector::new()
            .map_err(|e| format!("Failed to initialize TLS: {e}"))?;
        let connector = tokio_native_tls::TlsConnector::from(tls_conn);
        let tls_stream =
            tokio::time::timeout(EMAIL_IO_TIMEOUT, connector.connect(cfg.host.trim(), inner))
                .await
                .map_err(|_| "SMTP STARTTLS handshake timed out".to_string())?
                .map_err(|e| format!("SMTP STARTTLS handshake failed: {e}"))?;
        reader = BufReader::new(Box::new(tls_stream));

        write_smtp_line(reader.get_mut(), "EHLO loors.local").await?;
        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 250 {
            return Err(format!("SMTP post-STARTTLS EHLO failed ({code}): {msg}"));
        }
    }

    if !cfg.username.trim().is_empty() && !cfg.connection.trim().is_empty() {
        validate_no_crlf(&cfg.username, "SMTP username")?;
        let token =
            crate::connections::access_token_for_host(cfg.connection.trim(), cfg.host.trim())
                .await?;
        let initial = xoauth2_initial_response(cfg.username.trim(), &token)?;
        write_smtp_line(reader.get_mut(), &format!("AUTH XOAUTH2 {initial}")).await?;
        let (mut code, mut msg) = read_smtp_response(&mut reader).await?;
        if code == 334 {
            // The server reports why it refused the token and waits for an empty line.
            write_smtp_line(reader.get_mut(), "").await?;
            (code, msg) = read_smtp_response(&mut reader).await?;
        }
        if code != 235 {
            crate::connections::invalidate(cfg.connection.trim()).await;
            return Err(format!("SMTP XOAUTH2 failed ({code}): {msg}"));
        }
    } else if !cfg.username.trim().is_empty() {
        validate_no_crlf(&cfg.username, "SMTP username")?;
        validate_no_crlf(&cfg.password, "SMTP password")?;
        let plain = format!("\0{}\0{}", cfg.username.trim(), cfg.password);
        let encoded = BASE64.encode(plain.as_bytes());
        write_smtp_line(reader.get_mut(), &format!("AUTH PLAIN {encoded}")).await?;
        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 235 {
            if matches!(code, 502 | 504) {
                write_smtp_line(reader.get_mut(), "AUTH LOGIN").await?;
                let (c1, m1) = read_smtp_response(&mut reader).await?;
                if c1 != 334 {
                    return Err(format!("SMTP AUTH LOGIN failed ({c1}): {m1}"));
                }
                write_smtp_line(
                    reader.get_mut(),
                    &BASE64.encode(cfg.username.trim().as_bytes()),
                )
                .await?;
                let (c2, m2) = read_smtp_response(&mut reader).await?;
                if c2 != 334 {
                    return Err(format!("SMTP AUTH LOGIN user rejected ({c2}): {m2}"));
                }
                write_smtp_line(reader.get_mut(), &BASE64.encode(cfg.password.as_bytes())).await?;
                let (c3, m3) = read_smtp_response(&mut reader).await?;
                if c3 != 235 {
                    return Err(format!("SMTP authentication failed ({c3}): {m3}"));
                }
            } else {
                return Err(format!("SMTP authentication failed ({code}): {msg}"));
            }
        }
    }

    let from_addr = extract_bare_email(&email.from);
    validate_no_crlf(&from_addr, "From address")?;
    write_smtp_line(reader.get_mut(), &format!("MAIL FROM:<{from_addr}>")).await?;
    let (code, msg) = read_smtp_response(&mut reader).await?;
    if code != 250 {
        return Err(format!("SMTP MAIL FROM rejected ({code}): {msg}"));
    }

    for rcpt in email.to.iter().chain(email.cc.iter()) {
        let addr = extract_bare_email(rcpt);
        if addr.is_empty() {
            continue;
        }
        validate_no_crlf(&addr, "Recipient address")?;
        write_smtp_line(reader.get_mut(), &format!("RCPT TO:<{addr}>")).await?;
        let (code, msg) = read_smtp_response(&mut reader).await?;
        if !matches!(code, 250 | 251) {
            return Err(format!("SMTP RCPT TO <{addr}> rejected ({code}): {msg}"));
        }
    }

    write_smtp_line(reader.get_mut(), "DATA").await?;
    let (code, msg) = read_smtp_response(&mut reader).await?;
    if code != 354 {
        return Err(format!("SMTP DATA rejected ({code}): {msg}"));
    }

    // Dot-stuff and normalize CRLF
    let raw_str = String::from_utf8_lossy(raw_rfc5322);
    let mut stuffed = String::with_capacity(raw_str.len() + 64);
    for line in raw_str.split('\n') {
        let clean = line.strip_suffix('\r').unwrap_or(line);
        if clean.starts_with('.') {
            stuffed.push('.');
        }
        stuffed.push_str(clean);
        stuffed.push_str("\r\n");
    }
    stuffed.push_str(".\r\n");

    tokio::time::timeout(
        EMAIL_IO_TIMEOUT,
        reader.get_mut().write_all(stuffed.as_bytes()),
    )
    .await
    .map_err(|_| "SMTP DATA write timed out".to_string())?
    .map_err(|e| format!("SMTP DATA write error: {e}"))?;
    tokio::time::timeout(EMAIL_IO_TIMEOUT, reader.get_mut().flush())
        .await
        .map_err(|_| "SMTP DATA flush timed out".to_string())?
        .map_err(|e| format!("SMTP DATA flush error: {e}"))?;

    let (code, accepted_msg) = read_smtp_response(&mut reader).await?;
    if code != 250 {
        return Err(format!("SMTP message rejected ({code}): {accepted_msg}"));
    }

    let _ = write_smtp_line(reader.get_mut(), "QUIT").await;
    Ok(accepted_msg)
}

fn wrap_base64_76(data: &[u8]) -> String {
    let encoded = BASE64.encode(data);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 38);
    for chunk in encoded.as_bytes().chunks(76) {
        if let Ok(s) = std::str::from_utf8(chunk) {
            out.push_str(s);
            out.push_str("\r\n");
        }
    }
    out
}

fn encode_rfc2047_if_needed(text: &str) -> String {
    if text.is_ascii() {
        text.to_string()
    } else {
        format!("=?UTF-8?B?{}?=", BASE64.encode(text.as_bytes()))
    }
}

pub fn build_rfc5322_email(email: &OutboundEmail) -> Result<Vec<u8>, String> {
    validate_no_crlf(&email.from, "From")?;
    validate_no_crlf(&email.subject, "Subject")?;
    for r in email.to.iter().chain(email.cc.iter()) {
        validate_no_crlf(r, "Recipient")?;
    }
    if let Some(ref reply) = email.in_reply_to {
        validate_no_crlf(reply, "In-Reply-To")?;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let msg_id = format!("<loors.{now}.{}@loors.local>", hex::encode(random));
    let mut out = String::new();
    out.push_str(&format!("From: {}\r\n", email.from.trim()));
    out.push_str(&format!("To: {}\r\n", email.to.join(", ")));
    if !email.cc.is_empty() {
        out.push_str(&format!("Cc: {}\r\n", email.cc.join(", ")));
    }
    out.push_str(&format!(
        "Subject: {}\r\n",
        encode_rfc2047_if_needed(email.subject.trim())
    ));
    out.push_str(&format!("Message-ID: {msg_id}\r\n"));
    if let Some(ref reply) = email.in_reply_to {
        let r = reply.trim();
        if !r.is_empty() {
            out.push_str(&format!("In-Reply-To: {r}\r\n"));
            out.push_str(&format!("References: {r}\r\n"));
        }
    }
    out.push_str("MIME-Version: 1.0\r\n");

    let content_type = if email.html {
        "text/html; charset=UTF-8"
    } else {
        "text/plain; charset=UTF-8"
    };

    if email.attachment_paths.is_empty() {
        out.push_str(&format!("Content-Type: {content_type}\r\n"));
        out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        out.push_str(&wrap_base64_76(email.body.as_bytes()));
    } else {
        let boundary = format!("----=_LoorsPart_{now}_{}", std::process::id());
        out.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n"
        ));
        out.push_str(&format!("--{boundary}\r\n"));
        out.push_str(&format!("Content-Type: {content_type}\r\n"));
        out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        out.push_str(&wrap_base64_76(email.body.as_bytes()));

        let mut total_bytes = 0usize;
        for path in &email.attachment_paths {
            let file = std::fs::File::open(path)
                .map_err(|e| format!("Failed to open attachment '{}': {e}", path.display()))?;
            if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                return Err("Expected a regular attachment file".into());
            }
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(file, MAX_ATTACHMENT_BYTES as u64 + 1),
                &mut bytes,
            )
            .map_err(|e| e.to_string())?;
            if bytes.len() > MAX_ATTACHMENT_BYTES {
                return Err(format!(
                    "Attachment '{}' exceeds 10 MiB limit",
                    path.display()
                ));
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_TOTAL_ATTACHMENTS_BYTES {
                return Err("Total attachments exceed 25 MiB limit".into());
            }
            let fname = sanitize_attachment_filename(
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file.bin"),
            );
            out.push_str(&format!("\r\n--{boundary}\r\n"));
            out.push_str(&format!(
                "Content-Type: application/octet-stream; name=\"{fname}\"\r\n"
            ));
            out.push_str(&format!(
                "Content-Disposition: attachment; filename=\"{fname}\"\r\n"
            ));
            out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            out.push_str(&wrap_base64_76(&bytes));
        }
        out.push_str(&format!("\r\n--{boundary}--\r\n"));
    }

    Ok(out.into_bytes())
}

fn split_headers_and_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        return (&raw[..pos], &raw[pos + 4..]);
    }
    if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        return (&raw[..pos], &raw[pos + 2..]);
    }
    (raw, b"")
}

fn parse_headers(raw_headers: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(raw_headers);
    let mut unfolded = Vec::<String>::new();
    for line in text.lines() {
        let clean = line.strip_suffix('\r').unwrap_or(line);
        if (clean.starts_with(' ') || clean.starts_with('\t')) && !unfolded.is_empty() {
            if let Some(last) = unfolded.last_mut() {
                last.push(' ');
                last.push_str(clean.trim());
            }
        } else {
            unfolded.push(clean.to_string());
        }
    }
    let mut map = HashMap::new();
    for line in unfolded {
        if let Some((name, value)) = line.split_once(':') {
            map.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    map
}

fn decode_quoted_printable(input: &[u8], underscore_as_space: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'=' {
            if i + 2 < input.len() && input[i + 1] == b'\r' && input[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < input.len() && input[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < input.len() {
                if let Ok(hex) = std::str::from_utf8(&input[i + 1..i + 3]) {
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                }
            }
        } else if underscore_as_space && input[i] == b'_' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

pub fn decode_rfc2047(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("=?") {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + 2..];
        let Some(q1) = after_prefix.find('?') else {
            out.push_str("=?");
            rest = after_prefix;
            continue;
        };
        let after_charset = &after_prefix[q1 + 1..];
        let Some(q2) = after_charset.find('?') else {
            out.push_str("=?");
            rest = after_prefix;
            continue;
        };
        let encoding = &after_charset[..q2];
        let after_enc = &after_charset[q2 + 1..];
        let Some(end) = after_enc.find("?=") else {
            out.push_str("=?");
            rest = after_prefix;
            continue;
        };
        let payload = &after_enc[..end];
        if encoding.eq_ignore_ascii_case("B") {
            if let Ok(bytes) = BASE64.decode(payload.as_bytes()) {
                out.push_str(&String::from_utf8_lossy(&bytes));
            } else {
                out.push_str(payload);
            }
        } else if encoding.eq_ignore_ascii_case("Q") {
            let bytes = decode_quoted_printable(payload.as_bytes(), true);
            out.push_str(&String::from_utf8_lossy(&bytes));
        } else {
            out.push_str(payload);
        }
        rest = &after_enc[end + 2..];
    }
    out.push_str(rest);
    out
}

fn extract_header_param(header_val: &str, param_name: &str) -> Option<String> {
    let target = param_name.to_ascii_lowercase();
    for segment in header_val.split(';').skip(1) {
        if let Some((k, v)) = segment.split_once('=') {
            if k.trim().to_ascii_lowercase() == target {
                return Some(v.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
    }
    None
}

fn decode_body_bytes(body: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => {
            let compact: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            BASE64.decode(&compact).unwrap_or_else(|_| body.to_vec())
        }
        "quoted-printable" => decode_quoted_printable(body, false),
        _ => body.to_vec(),
    }
}

struct MimeAcc {
    plain_parts: Vec<String>,
    html_parts: Vec<String>,
    attachments: Vec<String>,
    total_attachment_bytes: usize,
}

fn walk_mime_part(
    raw: &[u8],
    attachment_dir: &Path,
    workspace_root: &Path,
    depth: u8,
    acc: &mut MimeAcc,
) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    let (raw_hdrs, raw_body) = split_headers_and_body(raw);
    let headers = parse_headers(raw_hdrs);
    let ct = headers
        .get("content-type")
        .map(|s| s.as_str())
        .unwrap_or("text/plain");
    let ct_main = ct
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .trim()
        .to_ascii_lowercase();
    let cte = headers
        .get("content-transfer-encoding")
        .map(|s| s.as_str())
        .unwrap_or("7bit");
    let cd = headers
        .get("content-disposition")
        .map(|s| s.as_str())
        .unwrap_or("");

    if ct_main.starts_with("multipart/") {
        if let Some(boundary) = extract_header_param(ct, "boundary") {
            let marker = format!("--{boundary}");
            let end_marker = format!("--{boundary}--");
            let mut started = false;
            let mut current: Vec<u8> = Vec::new();
            for line in raw_body.split_inclusive(|&byte| byte == b'\n') {
                let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
                let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
                if trimmed == end_marker.as_bytes() {
                    if started && !current.is_empty() {
                        let part = current
                            .strip_suffix(b"\r\n")
                            .or_else(|| current.strip_suffix(b"\n"))
                            .unwrap_or(&current);
                        walk_mime_part(part, attachment_dir, workspace_root, depth + 1, acc)?;
                    }
                    break;
                }
                if trimmed == marker.as_bytes() {
                    if started && !current.is_empty() {
                        let part = current
                            .strip_suffix(b"\r\n")
                            .or_else(|| current.strip_suffix(b"\n"))
                            .unwrap_or(&current);
                        walk_mime_part(part, attachment_dir, workspace_root, depth + 1, acc)?;
                    }
                    started = true;
                    current.clear();
                    continue;
                }
                if started {
                    current.extend_from_slice(line);
                }
            }
            return Ok(());
        }
    }

    let filename = extract_header_param(cd, "filename")
        .or_else(|| extract_header_param(ct, "name"))
        .map(|f| decode_rfc2047(&f));
    let is_attachment = cd.trim().to_ascii_lowercase().starts_with("attachment")
        || (filename.is_some() && !matches!(ct_main.as_str(), "text/plain" | "text/html"));

    let decoded = decode_body_bytes(raw_body, cte);
    if is_attachment {
        if acc.total_attachment_bytes.saturating_add(decoded.len()) <= MAX_TOTAL_ATTACHMENTS_BYTES {
            let fname = filename.unwrap_or_else(|| "attachment.bin".to_string());
            if let Ok(rel) = save_attachment_bytes(attachment_dir, workspace_root, &fname, &decoded)
            {
                acc.total_attachment_bytes += decoded.len();
                acc.attachments.push(rel);
            }
        }
        return Ok(());
    }

    if ct_main == "text/html" {
        let html = String::from_utf8_lossy(&decoded);
        acc.html_parts
            .push(crate::tools::docs::html_to_clean_markdown(&html));
    } else if ct_main.starts_with("text/") {
        acc.plain_parts
            .push(String::from_utf8_lossy(&decoded).trim().to_string());
    }
    Ok(())
}

fn inbound_message_id(headers: &HashMap<String, String>, raw: &[u8]) -> String {
    headers
        .get("message-id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("sha256:{}", hex::encode(Sha256::digest(raw))))
}

pub fn parse_rfc5322_email(
    raw: &[u8],
    attachment_dir: &Path,
    workspace_root: &Path,
) -> Result<InboundEmail, String> {
    let (raw_hdrs, _) = split_headers_and_body(raw);
    let headers = parse_headers(raw_hdrs);
    let from = headers
        .get("from")
        .map(|s| decode_rfc2047(s))
        .unwrap_or_default();
    let to = headers
        .get("to")
        .map(|s| decode_rfc2047(s))
        .unwrap_or_default();
    let subject = headers
        .get("subject")
        .map(|s| decode_rfc2047(s))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "(no subject)".to_string());
    let date = headers.get("date").cloned().unwrap_or_default();

    let mut acc = MimeAcc {
        plain_parts: Vec::new(),
        html_parts: Vec::new(),
        attachments: Vec::new(),
        total_attachment_bytes: 0,
    };
    walk_mime_part(raw, attachment_dir, workspace_root, 0, &mut acc)?;

    let body = if !acc.plain_parts.is_empty() {
        acc.plain_parts.join("\n\n")
    } else {
        acc.html_parts.join("\n\n")
    };

    let message_id = inbound_message_id(&headers, raw);

    Ok(InboundEmail {
        uid: None,
        message_id,
        from,
        to,
        subject,
        date,
        body: body.trim().to_string(),
        attachments: acc.attachments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn decodes_rfc2047_and_multipart_with_attachment() {
        assert_eq!(
            decode_rfc2047("Re: =?UTF-8?B?UXVlamEgZGUgY2xpZW50ZQ==?="),
            "Re: Queja de cliente"
        );
        let ws = tempfile::tempdir().unwrap();
        let attach_dir = ws.path().join(".loors/inbox/m1");
        let pdf_b64 = BASE64.encode(b"%PDF-1.4\nDummy CV\n");
        let raw = format!(
            "From: Ana <ana@example.com>\r\n\
             To: rrhh@empresa.com\r\n\
             Subject: =?UTF-8?Q?CV_Ingeniera?=\r\n\
             Message-ID: <cv-1@example.com>\r\n\
             Content-Type: multipart/mixed; boundary=\"BOUND123\"\r\n\r\n\
             --BOUND123\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\n\
             Adjunto mi CV para la oferta.\r\n\
             --BOUND123\r\n\
             Content-Type: application/pdf; name=\"cv_ana.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"cv_ana.pdf\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n\
             {pdf_b64}\r\n\
             --BOUND123--\r\n"
        );
        let parsed = parse_rfc5322_email(raw.as_bytes(), &attach_dir, ws.path()).unwrap();
        assert_eq!(parsed.from, "Ana <ana@example.com>");
        assert_eq!(parsed.subject, "CV Ingeniera");
        assert_eq!(parsed.message_id, "<cv-1@example.com>");
        assert!(parsed.body.contains("Adjunto mi CV"));
        assert_eq!(parsed.attachments, vec![".loors/inbox/m1/cv_ana.pdf"]);
        assert!(ws.path().join(".loors/inbox/m1/cv_ana.pdf").is_file());
    }

    #[test]
    fn builds_rfc5322_with_attachment_and_rejects_crlf_injection() {
        let ws = tempfile::tempdir().unwrap();
        let pdf = ws.path().join("ficha.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();

        let raw = build_rfc5322_email(&OutboundEmail {
            from: "rrhh@empresa.com".into(),
            to: vec!["manager@empresa.com".into()],
            cc: vec![],
            subject: "Candidato recomendado".into(),
            body: "Encaja con el puesto.".into(),
            html: false,
            in_reply_to: Some("<orig-1@example.com>".into()),
            attachment_paths: vec![pdf],
        })
        .unwrap();
        let text = String::from_utf8(raw).unwrap();
        assert!(text.contains("In-Reply-To: <orig-1@example.com>"));
        assert!(text.contains("filename=\"ficha.pdf\""));

        let bad = build_rfc5322_email(&OutboundEmail {
            from: "a@b.com\r\nBcc: evil@x.com".into(),
            to: vec!["c@d.com".into()],
            cc: vec![],
            subject: "hi".into(),
            body: "body".into(),
            html: false,
            in_reply_to: None,
            attachment_paths: vec![],
        });
        assert!(bad.is_err());
    }

    #[tokio::test]
    async fn loopback_imap_fetch_and_draft_append_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ws = tempfile::tempdir().unwrap();

        let server = tokio::spawn(async move {
            // 1. FETCH connection
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"* OK Mock IMAP ready\r\n").await.unwrap();
            let mut r = BufReader::new(sock);
            let mut line = String::new();
            // LOGIN
            r.read_line(&mut line).await.unwrap();
            let tag1 = line.split_whitespace().next().unwrap().to_string();
            r.get_mut()
                .write_all(format!("{tag1} OK LOGIN\r\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            // SELECT
            r.read_line(&mut line).await.unwrap();
            let tag2 = line.split_whitespace().next().unwrap().to_string();
            r.get_mut()
                .write_all(format!("{tag2} OK SELECT\r\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            // UID SEARCH
            r.read_line(&mut line).await.unwrap();
            let tag3 = line.split_whitespace().next().unwrap().to_string();
            r.get_mut()
                .write_all(format!("* SEARCH 7\r\n{tag3} OK SEARCH\r\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            // UID FETCH
            r.read_line(&mut line).await.unwrap();
            let tag4 = line.split_whitespace().next().unwrap().to_string();
            let mail = b"From: cliente@test.local\r\nSubject: Queja pedido\r\nMessage-ID: <q7@test>\r\n\r\nMi paquete no llega.";
            let resp = format!("* 1 FETCH (UID 7 BODY[] {{{}}}\r\n", mail.len());
            r.get_mut().write_all(resp.as_bytes()).await.unwrap();
            r.get_mut().write_all(mail).await.unwrap();
            r.get_mut()
                .write_all(format!(")\r\n{tag4} OK FETCH\r\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            // LOGOUT
            r.read_line(&mut line).await.unwrap();
            let tag5 = line.split_whitespace().next().unwrap().to_string();
            r.get_mut()
                .write_all(format!("{tag5} OK LOGOUT\r\n").as_bytes())
                .await
                .unwrap();

            // 2. APPEND \Draft connection
            let (mut sock2, _) = listener.accept().await.unwrap();
            sock2.write_all(b"* OK Mock IMAP ready\r\n").await.unwrap();
            let mut r2 = BufReader::new(sock2);
            line.clear();
            r2.read_line(&mut line).await.unwrap();
            r2.get_mut().write_all(b"A0001 OK LOGIN\r\n").await.unwrap();
            line.clear();
            r2.read_line(&mut line).await.unwrap();
            assert!(line.contains("(\\Draft)"));
            r2.get_mut()
                .write_all(b"+ Ready for literal data\r\n")
                .await
                .unwrap();
            let len_start = line.rfind('{').unwrap() + 1;
            let len_end = line.rfind('}').unwrap();
            let lit_len: usize = line[len_start..len_end].parse().unwrap();
            let mut buf = vec![0u8; lit_len + 2];
            r2.read_exact(&mut buf).await.unwrap();
            r2.get_mut()
                .write_all(b"A0002 OK APPEND\r\n")
                .await
                .unwrap();
        });

        let cfg = ImapConfig {
            host: "127.0.0.1".into(),
            port,
            tls: false,
            username: "bot@empresa.local".into(),
            password: "secret".into(),
            connection: String::new(),
        };
        let msgs = fetch_imap_messages(
            &cfg,
            "INBOX",
            "UNSEEN",
            10,
            false,
            &ws.path().join(".loors/inbox"),
            ws.path(),
            None,
            |_, _| true,
        )
        .await
        .unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].uid, Some(7));
        assert_eq!(msgs[0].subject, "Queja pedido");
        assert!(msgs[0].body.contains("Mi paquete no llega."));

        let draft = build_rfc5322_email(&OutboundEmail {
            from: "soporte@empresa.local".into(),
            to: vec!["cliente@test.local".into()],
            cc: vec![],
            subject: "Re: Queja pedido".into(),
            body: "Estamos revisando tu envio.".into(),
            html: false,
            in_reply_to: Some("<q7@test>".into()),
            attachment_paths: vec![],
        })
        .unwrap();
        append_imap_draft(&cfg, "Drafts", &draft).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_smtp_send_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"220 mock.smtp ESMTP\r\n").await.unwrap();
            let mut r = BufReader::new(sock);
            let mut line = String::new();
            // EHLO
            r.read_line(&mut line).await.unwrap();
            r.get_mut()
                .write_all(b"250-mock.smtp\r\n250 AUTH PLAIN\r\n")
                .await
                .unwrap();
            line.clear();
            // AUTH PLAIN
            r.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("AUTH PLAIN "));
            r.get_mut().write_all(b"235 Auth OK\r\n").await.unwrap();
            line.clear();
            // MAIL FROM
            r.read_line(&mut line).await.unwrap();
            assert!(line.contains("<rrhh@empresa.local>"));
            r.get_mut().write_all(b"250 OK\r\n").await.unwrap();
            line.clear();
            // RCPT TO
            r.read_line(&mut line).await.unwrap();
            assert!(line.contains("<lead@empresa.local>"));
            r.get_mut().write_all(b"250 OK\r\n").await.unwrap();
            line.clear();
            // DATA
            r.read_line(&mut line).await.unwrap();
            r.get_mut()
                .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                .await
                .unwrap();
            loop {
                line.clear();
                r.read_line(&mut line).await.unwrap();
                if line == ".\r\n" {
                    break;
                }
            }
            r.get_mut().write_all(b"250 Queued ok\r\n").await.unwrap();
        });

        let email = OutboundEmail {
            from: "RRHH <rrhh@empresa.local>".into(),
            to: vec!["lead@empresa.local".into()],
            cc: vec![],
            subject: "Candidato apto".into(),
            body: "Motivo: 5 anos en Rust.".into(),
            html: false,
            in_reply_to: None,
            attachment_paths: vec![],
        };
        let raw = build_rfc5322_email(&email).unwrap();
        let res = send_smtp_email(
            &SmtpConfig {
                host: "127.0.0.1".into(),
                port,
                tls_mode: "none".into(),
                username: "rrhh@empresa.local".into(),
                password: "secret".into(),
                connection: String::new(),
            },
            &email,
            &raw,
        )
        .await
        .unwrap();
        assert!(res.contains("250"));
        server.await.unwrap();
    }
}
