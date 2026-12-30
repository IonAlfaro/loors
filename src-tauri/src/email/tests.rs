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
        ImapFetch {
            mailbox: "INBOX",
            search_query: "UNSEEN",
            max_messages: 10,
            mark_seen: false,
            attachment_dir: &ws.path().join(".loors/inbox"),
            workspace_root: ws.path(),
        },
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

#[test]
fn text_is_read_in_the_character_set_it_was_written_in() {
    let ws = tempfile::tempdir().unwrap();
    let read = |raw: &[u8]| parse_rfc5322_email(raw, &ws.path().join("in"), ws.path()).unwrap();

    let latin = read(
        b"Subject: =?ISO-8859-1?Q?Reclamaci=F3n_a=F1o?=\r\nContent-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nEl env=EDo no lleg=F3",
    );
    assert_eq!(latin.subject, "Reclamación año");
    assert_eq!(latin.body, "El envío no llegó");
    // No character set announced.
    assert_eq!(read(b"Subject: x\r\n\r\nma\xf1ana").body, "mañana");
    assert_eq!(read("Subject: x\r\n\r\nmañana".as_bytes()).body, "mañana");
    // A long subject comes in pieces.
    assert_eq!(
        decode_rfc2047("Re: =?UTF-8?Q?pre?=\r\n =?UTF-8?Q?supuesto?= final"),
        "Re: presupuesto final"
    );

    let attached = read(
        b"Content-Type: application/pdf\r\nContent-Disposition: attachment; filename*=UTF-8''informe%20final.pdf\r\n\r\n%PDF",
    );
    assert_eq!(attached.attachments, vec!["in/informe_final.pdf"]);
}

#[test]
fn an_outgoing_email_has_a_date_and_encodes_the_names() {
    let raw = build_rfc5322_email(&OutboundEmail {
        from: "José Núñez <jose@empresa.local>".into(),
        to: vec!["Ana <ana@test.local>".into()],
        cc: vec![],
        subject: "x".into(),
        body: "y".into(),
        html: false,
        in_reply_to: None,
        attachment_paths: vec![],
    })
    .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(raw.is_ascii() && raw.starts_with("Date: "), "{raw}");
    let from = raw.lines().find(|l| l.starts_with("From: ")).unwrap();
    assert_eq!(
        decode_rfc2047(from),
        "From: José Núñez <jose@empresa.local>"
    );
    assert!(raw.contains("To: Ana <ana@test.local>\r\n"));
}

/// A mailbox with three messages: 1 from a stranger, 2 too large to read, 3 from Ana.
async fn small_mailbox() -> (ImapConfig, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let _ = sock.write_all(b"* OK ready\r\n").await;
            let mut reader = BufReader::new(sock);
            let mut line = String::new();
            while reader.read_line(&mut line).await.is_ok_and(|n| n > 0) {
                let command = line.trim_end().to_string();
                line.clear();
                log.lock().unwrap().push(command.clone());
                let tag = command.split_whitespace().next().unwrap().to_string();
                let body = |uid: u8, from: &str| {
                    let mail = format!("From: {from}\r\nMessage-ID: <{uid}@t>\r\n\r\nhi");
                    format!("* 1 FETCH (BODY[] {{{}}}\r\n{mail})\r\n", mail.len())
                };
                let head = command.contains("[HEADER]");
                let answer = if command.contains("SEARCH") {
                    "* SEARCH 1 2 3\r\n".to_string()
                } else if command.contains("FETCH 1 ") {
                    body(1, "stranger@x.test")
                } else if command.contains("FETCH 2 ") && head {
                    body(2, "ana@test.local")
                } else if command.contains("FETCH 2 ") {
                    "* 1 FETCH (BODY[] {99999999}\r\n".to_string()
                } else if command.contains("FETCH 3 ") {
                    body(3, "ana@test.local")
                } else {
                    String::new()
                };
                let _ = reader
                    .get_mut()
                    .write_all(format!("{answer}{tag} OK done\r\n").as_bytes())
                    .await;
            }
        }
    });
    let cfg = ImapConfig {
        host: "127.0.0.1".into(),
        port,
        tls: false,
        username: "me".into(),
        password: "secret".into(),
        connection: String::new(),
    };
    (cfg, seen)
}

#[tokio::test]
async fn a_message_that_cannot_be_read_does_not_hold_back_the_next_and_strangers_stay_unread() {
    let (cfg, seen) = small_mailbox().await;
    let ws = tempfile::tempdir().unwrap();
    let mut cursor = 0;
    let mut poll = async || {
        fetch_imap_messages(
            &cfg,
            ImapFetch {
                mailbox: "INBOX",
                search_query: "UNSEEN",
                max_messages: 25,
                mark_seen: true,
                attachment_dir: &ws.path().join("in"),
                workspace_root: ws.path(),
            },
            Some(&mut cursor),
            |from, _| from.contains("ana@"),
        )
        .await
    };
    assert!(poll().await.unwrap_err().contains("message 2"));
    let found = poll().await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].from, "ana@test.local");
    let seen = seen.lock().unwrap();
    let marked: Vec<_> = seen.iter().filter(|c| c.contains("STORE")).collect();
    assert_eq!(marked.len(), 1, "{seen:?}");
    assert!(marked[0].ends_with("UID STORE 3 +FLAGS.SILENT (\\Seen)"));
    // Of the stranger's message only the headers were downloaded.
    assert!(seen
        .iter()
        .any(|c| c.contains("FETCH 1 (BODY.PEEK[HEADER])")));
    assert!(!seen.iter().any(|c| c.contains("FETCH 1 (BODY.PEEK[])")));
}
