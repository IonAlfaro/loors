use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn html_to_markdown_keeps_links_and_decodes_ddg_uddg() {
    let html = r#"<div><a class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ftienda.es%2Fcafetera&amp;rut=1">Cafetera Express 89 EUR</a></div>"#;
    let md = html_to_clean_markdown(html);
    assert!(md.contains("[Cafetera Express 89 EUR](https://tienda.es/cafetera)"));
}

#[test]
fn extracts_og_image_and_published_date_from_html() {
    let html = r#"<html><head>
            <meta property="article:published_time" content="2026-11-25T08:00:00Z" />
            <meta property="og:image" content="https://cdn.example.com/news/tiangong.jpg" />
        </head><body><img src="https://cdn.example.com/photo/crew.webp" /></body></html>"#;
    let meta = extract_html_page_meta(html);
    assert!(meta.contains("2026-11-25T08:00:00Z"));
    assert!(meta.contains("https://cdn.example.com/news/tiangong.jpg"));
    assert!(meta.contains("https://cdn.example.com/photo/crew.webp"));
}

#[tokio::test]
async fn extracts_docx_xml_paragraphs() {
    let p = std::env::temp_dir().join(format!(
        "loors-docx-test-{}.docx",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    {
        let f = File::create(&p).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("word/document.xml", opts).unwrap();
        zw.write_all(
                br#"<w:document><w:body><w:p><w:r><w:t>Contract Alpha</w:t></w:r></w:p><w:p><w:r><w:t>Amount: 500 &amp; VAT</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();
        zw.finish().unwrap();
    }
    let text = read_document_or_text(&p).await.unwrap();
    assert_eq!(
        decode_xml_entities("Caf&#233; &#xF1; &amp;lt;"),
        "Café ñ &lt;"
    );
    assert!(text.contains("Contract Alpha"));
    assert!(text.contains("Amount: 500 & VAT"));
    let _ = fs::remove_file(&p);
}

#[tokio::test]
async fn pdf_extraction_emits_page_markers_and_slices_pages() {
    use lopdf::{Document, Object, Stream};
    let p = std::env::temp_dir().join(format!(
        "loors-pdf-pages-{}.pdf",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Font".to_vec())),
        ("Subtype", Object::Name(b"Type1".to_vec())),
        ("BaseFont", Object::Name(b"Helvetica".to_vec())),
    ]));
    let mut res_font = lopdf::Dictionary::new();
    res_font.set("F1", font_id);
    let mut resources = lopdf::Dictionary::new();
    resources.set("Font", res_font);
    let res_id = doc.add_object(resources);

    let c1_id = doc.add_object(Stream::new(
        lopdf::Dictionary::new(),
        b"BT /F1 12 Tf 72 720 Td (Clause One of the Contract) Tj ET".to_vec(),
    ));
    let c2_id = doc.add_object(Stream::new(
        lopdf::Dictionary::new(),
        b"BT /F1 12 Tf 72 720 Td (Clause Two of Termination) Tj ET".to_vec(),
    ));

    let p1_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Page".to_vec())),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
        ),
        ("Resources", Object::Reference(res_id)),
        ("Contents", Object::Reference(c1_id)),
    ]));
    let p2_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Page".to_vec())),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
        ),
        ("Resources", Object::Reference(res_id)),
        ("Contents", Object::Reference(c2_id)),
    ]));
    doc.objects.insert(
        pages_id,
        Object::Dictionary(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Pages".to_vec())),
            (
                "Kids",
                Object::Array(vec![Object::Reference(p1_id), Object::Reference(p2_id)]),
            ),
            ("Count", Object::Integer(2)),
        ])),
    );
    let cat_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Catalog".to_vec())),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", cat_id);
    doc.save(&p).unwrap();

    let text = read_document_or_text(&p).await.unwrap();
    assert!(text.contains("--- [Page 1] ---"), "got: {text}");
    assert!(text.contains("Clause One"), "got: {text}");
    assert!(text.contains("--- [Page 2] ---"), "got: {text}");
    assert!(text.contains("Clause Two"), "got: {text}");

    let p2_only = slice_document_pages(&text, Some(2), Some(2));
    assert!(!p2_only.contains("Clause One"));
    assert!(p2_only.contains("Clause Two"));

    let _ = fs::remove_file(&p);
}

#[tokio::test]
async fn compare_documents_produces_multi_hunk_redline_across_docx_or_text() {
    let dir = tempfile::tempdir().unwrap();
    let make_docx = |name: &str, paragraphs: &[&str]| {
        let f = File::create(dir.path().join(name)).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("word/document.xml", opts).unwrap();
        let mut xml = String::from("<w:document><w:body>");
        for p in paragraphs {
            xml.push_str(&format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"));
        }
        xml.push_str("</w:body></w:document>");
        zw.write_all(xml.as_bytes()).unwrap();
        zw.finish().unwrap();
    };

    let mut a_lines = vec![
        "Clause 1. Subject of the contract.",
        "Delivery term: 30 days.",
    ];
    let mut b_lines = vec![
        "Clause 1. Subject of the contract.",
        "Delivery term: 15 days.",
    ];
    for i in 1..=25 {
        let s = Box::leak(format!("Intermediate clause {i} unchanged.").into_boxed_str());
        a_lines.push(s);
        b_lines.push(s);
    }
    a_lines.push("Clause 12. Penalty for delay.");
    a_lines.push("Importe maximo: 1000 EUR.");
    b_lines.push("Clause 12. Penalty for delay.");
    b_lines.push("Importe maximo: 5000 EUR.");

    make_docx("v1.docx", &a_lines);
    make_docx("v2.docx", &b_lines);

    let diff =
        compare_documents_in_workspace(dir.path().to_str().unwrap(), "v1.docx", "v2.docx", 2)
            .await
            .unwrap();

    assert!(
        diff.contains("+2 lines added, -2 lines removed in 2 change block(s)"),
        "got: {diff}"
    );
    assert!(diff.contains("- Delivery term: 30 days."), "got: {diff}");
    assert!(diff.contains("+ Delivery term: 15 days."), "got: {diff}");
    assert!(diff.contains("Clause 12"), "got: {diff}");
    assert!(diff.contains("+ Importe maximo: 5000 EUR."), "got: {diff}");
}
