use super::*;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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
