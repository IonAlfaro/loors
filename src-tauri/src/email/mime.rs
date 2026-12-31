//! Building messages and reading them back: headers, encodings and attachments.

use super::transport::{
    extract_bare_email, is_loopback_host, read_smtp_response, sanitize_attachment_filename,
    save_attachment_bytes, validate_no_crlf, write_smtp_line, xoauth2_initial_response, BoxStream,
    InboundEmail, OutboundEmail, SmtpConfig, EMAIL_IO_TIMEOUT, MAX_ATTACHMENT_BYTES,
    MAX_TOTAL_ATTACHMENTS_BYTES,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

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

pub(super) fn wrap_base64_76(data: &[u8]) -> String {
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

pub(super) fn encode_rfc2047_if_needed(text: &str) -> String {
    if text.is_ascii() {
        text.to_string()
    } else {
        format!("=?UTF-8?B?{}?=", BASE64.encode(text.as_bytes()))
    }
}

/// An address as it goes in a header: the name in it is encoded when it is not plain ASCII.
fn encode_address(raw: &str) -> String {
    let raw = raw.trim();
    match raw.rfind('<') {
        Some(at) if !raw.is_ascii() => {
            let name = raw[..at].trim().trim_matches('"');
            format!("{} {}", encode_rfc2047_if_needed(name), &raw[at..])
        }
        _ => raw.to_string(),
    }
}

fn encode_address_list(addresses: &[String]) -> String {
    let encoded: Vec<String> = addresses.iter().map(|a| encode_address(a)).collect();
    encoded.join(", ")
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
    if let Ok(date) =
        jiff::fmt::rfc2822::DateTimePrinter::new().timestamp_to_string(&jiff::Timestamp::now())
    {
        out.push_str(&format!("Date: {date}\r\n"));
    }
    out.push_str(&format!("From: {}\r\n", encode_address(&email.from)));
    out.push_str(&format!("To: {}\r\n", encode_address_list(&email.to)));
    if !email.cc.is_empty() {
        out.push_str(&format!("Cc: {}\r\n", encode_address_list(&email.cc)));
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

pub(super) fn split_headers_and_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        return (&raw[..pos], &raw[pos + 4..]);
    }
    if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        return (&raw[..pos], &raw[pos + 2..]);
    }
    (raw, b"")
}

pub(super) fn parse_headers(raw_headers: &[u8]) -> HashMap<String, String> {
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

pub(super) fn decode_quoted_printable(input: &[u8], underscore_as_space: bool) -> Vec<u8> {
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

/// Text in the character set it says it is in. Without a known one it is read as UTF-8 or, when it
/// is not valid UTF-8, as Windows-1252, which is what older mail programs send unannounced.
fn decode_charset(bytes: &[u8], charset: Option<&str>) -> String {
    let named = charset.and_then(|name| encoding_rs::Encoding::for_label(name.trim().as_bytes()));
    let encoding = named.unwrap_or_else(|| match std::str::from_utf8(bytes) {
        Ok(_) => encoding_rs::UTF_8,
        Err(_) => encoding_rs::WINDOWS_1252,
    });
    encoding.decode(bytes).0.into_owned()
}

pub fn decode_rfc2047(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    let mut after_encoded = false;
    while let Some(start) = rest.find("=?") {
        // Space between two encoded words is only there to split a long text.
        if !(after_encoded && rest[..start].trim().is_empty()) {
            out.push_str(&rest[..start]);
        }
        after_encoded = false;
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
        // The charset may carry a language: `utf-8*es`.
        let charset = after_prefix[..q1].split('*').next();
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
                out.push_str(&decode_charset(&bytes, charset));
            } else {
                out.push_str(payload);
            }
        } else if encoding.eq_ignore_ascii_case("Q") {
            let bytes = decode_quoted_printable(payload.as_bytes(), true);
            out.push_str(&decode_charset(&bytes, charset));
        } else {
            out.push_str(payload);
        }
        rest = &after_enc[end + 2..];
        after_encoded = true;
    }
    out.push_str(rest);
    out
}

/// A file name written as `filename*=UTF-8''informe%20a%C3%B1o.pdf` (RFC 2231).
fn extended_param(header_val: &str, param_name: &str) -> Option<String> {
    let value = extract_header_param(header_val, &format!("{param_name}*"))?;
    let mut parts = value.splitn(3, '\'');
    let (charset, _language, text) = (parts.next()?, parts.next()?, parts.next()?);
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let escaped = (first == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(escaped.unwrap_or(first));
        rest = if escaped.is_some() { &tail[2..] } else { tail };
    }
    Some(decode_charset(&bytes, Some(charset)))
}

pub(super) fn extract_header_param(header_val: &str, param_name: &str) -> Option<String> {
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

pub(super) fn decode_body_bytes(body: &[u8], encoding: &str) -> Vec<u8> {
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

pub(super) struct MimeAcc {
    pub(super) plain_parts: Vec<String>,
    pub(super) html_parts: Vec<String>,
    pub(super) attachments: Vec<String>,
    pub(super) total_attachment_bytes: usize,
}

pub(super) fn walk_mime_part(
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

    let filename = extended_param(cd, "filename").or_else(|| {
        extract_header_param(cd, "filename")
            .or_else(|| extract_header_param(ct, "name"))
            .map(|f| decode_rfc2047(&f))
    });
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

    let charset = extract_header_param(ct, "charset");
    if ct_main == "text/html" {
        let html = decode_charset(&decoded, charset.as_deref());
        acc.html_parts
            .push(crate::tools::docs::html_to_clean_markdown(&html));
    } else if ct_main.starts_with("text/") {
        acc.plain_parts.push(
            decode_charset(&decoded, charset.as_deref())
                .trim()
                .to_string(),
        );
    }
    Ok(())
}

pub(super) fn inbound_message_id(headers: &HashMap<String, String>, raw: &[u8]) -> String {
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
