use super::*;
use std::io::Read;

const SAMPLE: &str = "# Quarterly report\n\nIntro with **bold**, *italic*, `code` and a [link](https://example.org/a?b=1&c=2).\n\n## Findings\n\n- first\n- second\n  - nested\n\n1. one\n2. two\n\nBetween lists.

3. later list\n\n- [x] done\n- [ ] todo\n\n| Item | Price |\n|:-----|------:|\n| Tea | 3 |\n| Cake & co | 4 |\n\n> quoted wisdom\n\n```\nlet x = 1;\nlet y = 2;\n```\n\n---\n\n<script>alert(1)</script> and [bad](javascript:alert(1))\n";

fn well_formed(xml: &str) {
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(_) => {}
            Err(error) => panic!("malformed XML: {error}\n{xml}"),
        }
    }
}

fn read_part(path: &std::path::Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut out = String::new();
    archive
        .by_name(name)
        .unwrap_or_else(|_| panic!("missing part {name}"))
        .read_to_string(&mut out)
        .unwrap();
    out
}

#[tokio::test]
async fn markdown_becomes_a_styled_well_formed_docx_that_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let path = create_report_from_markdown(workspace, "out/report.docx", "docx", SAMPLE)
        .await
        .unwrap();
    let file = dir.path().join(&path);
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/_rels/document.xml.rels",
        "word/styles.xml",
        "word/numbering.xml",
        "word/footer1.xml",
        "docProps/core.xml",
        "docProps/app.xml",
    ] {
        well_formed(&read_part(&file, part));
    }
    let document = read_part(&file, "word/document.xml");
    assert!(document.contains(r#"<w:pStyle w:val="Heading2"/>"#));
    assert!(document.contains(r#"<w:hyperlink r:id="rId10""#));
    assert!(document.contains("<w:tblHeader/>"));
    assert!(document.contains(r#"<w:jc w:val="right"/>"#));
    assert!(!document.contains("<script>"));
    let rels = read_part(&file, "word/_rels/document.xml.rels");
    assert!(rels.contains("https://example.org/a?b=1&amp;c=2"));
    assert!(
        !rels.contains("javascript"),
        "unsafe links must not become hyperlinks"
    );
    // Each numbered list restarts through its own numId.
    let numbering = read_part(&file, "word/numbering.xml");
    assert!(numbering.contains(r#"<w:num w:numId="2">"#));
    assert!(numbering.contains(r#"<w:startOverride w:val="3"/>"#));
    assert!(read_part(&file, "docProps/core.xml").contains("<dc:title>Quarterly report</dc:title>"));

    // The reader we ship understands what the writer produced.
    let text = crate::tools::docs::read_document_or_text(&file)
        .await
        .unwrap();
    assert!(text.starts_with("# Quarterly report\n\n"), "{text}");
    assert!(
        text.contains("**bold**") && text.contains("*italic*"),
        "{text}"
    );
    assert!(
        text.contains("[link](https://example.org/a?b=1&c=2)"),
        "{text}"
    );
    assert!(text.contains("## Findings"), "{text}");
    assert!(text.contains("- first\n- second\n  - nested"), "{text}");
    assert!(text.contains("1. one\n2. two"), "{text}");
    assert!(
        text.contains("| Item | Price |\n| --- | --- |\n| Tea | 3 |"),
        "{text}"
    );
    assert!(text.contains("| Cake & co | 4 |"), "{text}");
}

#[tokio::test]
async fn structured_content_still_works_and_is_validated() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let content = serde_json::json!({
        "title": "Old style",
        "sections": [{"heading": "Part", "paragraphs": ["line one\nline two"],
            "table": {"headers": ["a", "b"], "rows": [["1", "2"], [12.5, null]]}}]
    });
    let path = create_report(workspace, "old.docx", "docx", content)
        .await
        .unwrap();
    let text = crate::tools::docs::read_document_or_text(&dir.path().join(path))
        .await
        .unwrap();
    assert!(text.starts_with("# Old style"), "{text}");
    assert!(
        text.contains("## Part") && text.contains("| a | b |") && text.contains("| 12.5 |"),
        "{text}"
    );

    let bad = serde_json::json!({"title": "x", "sections": [{"table": {"headers": ["a"], "rows": [["1", "2"]]}}]});
    assert!(create_report(workspace, "bad.docx", "docx", bad)
        .await
        .is_err());
    assert!(
        create_report_from_markdown(workspace, "e.docx", "docx", "  ")
            .await
            .is_err()
    );
    assert!(
        create_report_from_markdown(workspace, "e.txt", "docx", "# x")
            .await
            .is_err()
    );
}

#[test]
fn html_for_pdf_escapes_raw_html_and_keeps_structure() {
    let doc = markdown::parse(SAMPLE);
    let html = html::render(&doc);
    assert!(html.contains("<h2>Findings</h2>"));
    assert!(html.contains("<ol start=\"1\">") && html.contains("<ul>"));
    // The box and its text share a line.
    assert!(html.contains("li.task > p:first-child { display: inline; }"));
    assert!(html.contains("<th style=\"text-align:right\">Price</th>"));
    assert!(html.contains("<pre><code>let x = 1;\nlet y = 2;</code></pre>"));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!html.contains("href=\"javascript"));
    assert!(html.contains(r#"href="https://example.org/a?b=1&amp;c=2""#));
}

#[test]
fn hostile_nesting_is_flattened() {
    let deep = ">".repeat(5000) + " deep";
    let doc = markdown::parse(&deep);
    let html = html::render(&doc);
    assert!(html.contains("deep"));
    let lists = "- a\n".to_string() + &"  - b\n".repeat(200);
    assert!(!html::render(&markdown::parse(&lists)).is_empty());
}

/// Needs Chrome, Chromium or Edge installed: `cargo test -- --ignored markdown_pdf`.
#[tokio::test]
#[ignore = "requires a system browser"]
async fn markdown_pdf_prints_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let path = create_report_from_markdown(workspace, "report.pdf", "pdf", SAMPLE)
        .await
        .unwrap();
    let text = crate::tools::docs::read_document_or_text(&dir.path().join(path))
        .await
        .unwrap();
    assert!(
        text.contains("Quarterly report") && text.contains("Findings"),
        "{text}"
    );
    assert!(text.contains("Cake & co"), "{text}");
}
