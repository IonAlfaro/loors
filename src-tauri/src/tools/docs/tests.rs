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

fn write_zip(name: &str, entries: &[(&str, &str)]) -> std::path::PathBuf {
    let (stem, ext) = name.rsplit_once('.').unwrap();
    let p = std::env::temp_dir().join(format!(
        "loors-{stem}-{}.{ext}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let f = File::create(&p).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default();
    for (entry, body) in entries {
        zw.start_file(*entry, opts).unwrap();
        zw.write_all(body.as_bytes()).unwrap();
    }
    zw.finish().unwrap();
    p
}

const W_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

#[tokio::test]
async fn docx_becomes_structured_markdown() {
    let document = format!(
        r#"<w:document {W_NS}><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Contract</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">Plain </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>bold</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> text</w:t></w:r>
<w:hyperlink r:id="rId5"><w:r><w:t>site</w:t></w:r></w:hyperlink><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>first</w:t></w:r></w:p>
<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>second</w:t></w:r></w:p>
<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>dot</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Price | EUR</w:t></w:r></w:p></w:tc></w:tr>
<w:tr><w:tc><w:p><w:r><w:t>Tea</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>3</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:del><w:r><w:delText>removed</w:delText></w:r></w:del></w:p>
</w:body></w:document>"#
    );
    let styles = format!(
        r#"<w:styles {W_NS}><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style></w:styles>"#
    );
    let numbering = format!(
        r#"<w:numbering {W_NS}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum>
<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#
    );
    let rels = r#"<Relationships><Relationship Id="rId5" Type="http://x/hyperlink" Target="https://example.com/a b" TargetMode="External"/></Relationships>"#;
    let notes = format!(
        r#"<w:footnotes {W_NS}><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>See annex.</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let p = write_zip(
        "rich.docx",
        &[
            ("word/document.xml", &document),
            ("word/styles.xml", &styles),
            ("word/numbering.xml", &numbering),
            ("word/_rels/document.xml.rels", rels),
            ("word/footnotes.xml", &notes),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(md.starts_with("# Contract\n\n"), "{md}");
    assert!(
        md.contains("Plain **bold text**[site](https://example.com/a%20b)[^2]"),
        "{md}"
    );
    assert!(md.contains("1. first\n2. second"), "{md}");
    assert!(md.contains("- dot"), "{md}");
    assert!(
        md.contains("| Item | Price \\| EUR |\n| --- | --- |\n| Tea | 3 |"),
        "{md}"
    );
    assert!(md.contains("[^2]: See annex."), "{md}");
    assert!(!md.contains("removed"), "{md}");
}

#[tokio::test]
async fn xlsx_keeps_dates_percentages_booleans_and_sheet_names() {
    let workbook = r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>
<sheet name="Ventas" sheetId="1" r:id="rId1"/><sheet name="Oculta" sheetId="2" state="hidden" r:id="rId2"/></sheets></workbook>"#;
    let rels = r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="worksheets/sheet2.xml"/></Relationships>"#;
    let styles = r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="dd/mm/yyyy"/></numFmts>
<cellXfs><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="9"/></cellXfs></styleSheet>"#;
    let shared = r#"<sst><si><t>Name</t></si><si><r><t>Ana</t></r><r><t> Ruiz</t></r></si><si><t>When</t></si></sst>"#;
    let sheet1 = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="inlineStr"><is><t>Rate</t></is></c><c r="E1" t="inlineStr"><is><t>OK</t></is></c></row>
<row r="2"><c r="A2" t="s"><v>1</v></c><c r="C2" s="1"><v>45000</v></c><c r="D2" s="2"><v>0.155</v></c><c r="E2" t="b"><v>1</v></c></row>
<row r="3"><c r="A3"><v>0.30000000000000004</v></c></row>
</sheetData></worksheet>"#;
    let sheet2 = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>secret</t></is></c></row></sheetData></worksheet>"#;
    let p = write_zip(
        "book.xlsx",
        &[
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/styles.xml", styles),
            ("xl/sharedStrings.xml", shared),
            ("xl/worksheets/sheet1.xml", sheet1),
            ("xl/worksheets/sheet2.xml", sheet2),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(md.starts_with("## Ventas\n"), "{md}");
    assert!(md.contains("| Name | When | Rate | OK |"), "{md}");
    assert!(
        md.contains(
            "| Ana Ruiz | 15/03/2023"
                .replace("15/03/2023", "2023-03-15")
                .as_str()
        ),
        "{md}"
    );
    assert!(md.contains("| 15.5% | TRUE |"), "{md}");
    assert!(md.contains("| 0.3 |"), "{md}");
    assert!(md.contains("## Oculta (hidden)"), "{md}");
}

#[tokio::test]
async fn pptx_orders_slides_and_extracts_title_bullets_tables_and_notes() {
    let ns = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let pres = format!(
        r#"<p:presentation {ns}><p:sldIdLst><p:sldId id="1" r:id="rId2"/><p:sldId id="2" r:id="rId1"/></p:sldIdLst></p:presentation>"#
    );
    let pres_rels = r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/><Relationship Id="rId2" Target="slides/slide2.xml"/></Relationships>"#;
    let slide = |title: &str| {
        format!(
            r#"<p:sld {ns}><p:cSld><p:spTree>
<p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="100"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>point one</a:t></a:r></a:p><a:p><a:pPr lvl="1"/><a:r><a:t>sub point</a:t></a:r></a:p></p:txBody></p:sp>
<p:graphicFrame><p:xfrm><a:off x="0" y="200"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>H1</a:t></a:r></a:p></a:txBody></a:tc></a:tr><a:tr><a:tc><a:txBody><a:p><a:r><a:t>v1</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>
</p:spTree></p:cSld></p:sld>"#
        )
    };
    let first = slide("Opening");
    let second = slide("Closing");
    let slide2_rels = r#"<Relationships><Relationship Id="rId9" Type="http://x/notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#;
    let notes = format!(
        r#"<p:notes {ns}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Say hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#
    );
    let p = write_zip(
        "deck.pptx",
        &[
            ("ppt/presentation.xml", &pres),
            ("ppt/_rels/presentation.xml.rels", pres_rels),
            ("ppt/slides/slide1.xml", &first),
            ("ppt/slides/slide2.xml", &second),
            ("ppt/slides/_rels/slide2.xml.rels", slide2_rels),
            ("ppt/notesSlides/notesSlide1.xml", &notes),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    // presentation.xml lists slide2.xml first.
    assert!(
        md.starts_with(
            "## Slide 1\n\n### Closing\n\n- point one\n  - sub point\n\n| H1 |\n| --- |\n| v1 |"
        ),
        "{md}"
    );
    assert!(md.contains("### Notes\n\nSay hello"), "{md}");
    assert!(md.contains("## Slide 2\n\n### Opening"), "{md}");
    let slide_two = slice_document_pages(&md, Some(2), Some(2));
    assert!(
        slide_two.contains("Opening") && !slide_two.contains("Closing"),
        "{slide_two}"
    );
}

#[tokio::test]
async fn odt_keeps_headings_lists_and_emphasis() {
    let content = r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:style="s" xmlns:fo="f" xmlns:table="tb" xmlns:xlink="x">
<office:automatic-styles><style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
<text:list-style style:name="L1"><text:list-level-style-number/></text:list-style></office:automatic-styles>
<office:body><office:text>
<text:h text:outline-level="2">Chapter</text:h>
<text:p>Hello <text:span text:style-name="T1">world</text:span> <text:a xlink:href="https://e.org">link</text:a></text:p>
<text:list text:style-name="L1"><text:list-item><text:p>one</text:p></text:list-item><text:list-item><text:p>two</text:p></text:list-item></text:list>
<table:table><table:table-row><table:table-cell><text:p>a</text:p></table:table-cell><table:table-cell><text:p>b</text:p></table:table-cell></table:table-row></table:table>
</office:text></office:body></office:document-content>"#;
    let p = write_zip("doc.odt", &[("content.xml", content)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.starts_with("## Chapter\n\nHello **world** [link](https://e.org)"),
        "{md}"
    );
    assert!(md.contains("1. one\n2. two"), "{md}");
    assert!(md.contains("| a | b |\n| --- | --- |"), "{md}");
}

#[tokio::test]
async fn epub_follows_spine_order_and_lists_metadata() {
    let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let opf = r#"<package xmlns:dc="d"><metadata><dc:title>My Book</dc:title><dc:creator>A. Writer</dc:creator></metadata>
<manifest><item id="a" href="b.xhtml"/><item id="b" href="a.xhtml"/><item id="nav" href="nav.xhtml" properties="nav"/></manifest>
<spine><itemref idref="a"/><itemref idref="b"/><itemref idref="nav"/></spine></package>"#;
    let p = write_zip(
        "book.epub",
        &[
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            (
                "OEBPS/a.xhtml",
                "<html><body><p>second file, read last</p></body></html>",
            ),
            (
                "OEBPS/b.xhtml",
                "<html><body><p>first file, read first</p></body></html>",
            ),
            (
                "OEBPS/nav.xhtml",
                "<html><body><p>table of contents</p></body></html>",
            ),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.starts_with("**Title:** My Book\n**Authors:** A. Writer\n\n--- [Chapter 1] ---"),
        "{md}"
    );
    assert!(
        md.find("read first").unwrap() < md.find("read last").unwrap(),
        "{md}"
    );
    assert!(!md.contains("table of contents"), "{md}");
}

#[test]
fn xml_parser_rejects_deep_nesting_and_ignores_entities() {
    let deep = format!("{}{}", "<a>".repeat(500), "</a>".repeat(500));
    assert!(super::markdown::parse_xml(&deep).is_err());
    let doc = r#"<!DOCTYPE x [<!ENTITY boom "BOOM">]><x>a &boom; &amp; &#233;</x>"#;
    let root = super::markdown::parse_xml(doc).unwrap();
    assert_eq!(root.text(), "a  & é");
}

#[tokio::test]
async fn pdf_tables_are_rebuilt_from_text_positions() {
    use lopdf::{Document, Object, Stream};
    let p = std::env::temp_dir().join(format!(
        "loors-pdf-table-{}.pdf",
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

    let mut content = String::from("BT /F1 11 Tf 1 0 0 1 72 760 Tm (Quarterly statement) Tj ET\n");
    let rows = [
        ("Concept", "Units", "Amount"),
        ("Hosting", "12", "480.00"),
        ("Support plan", "4", "1200.00"),
        ("Training", "2", "300.00"),
    ];
    for (i, (a, b, c)) in rows.iter().enumerate() {
        let y = 700 - i as i32 * 18;
        content.push_str(&format!(
            "BT /F1 11 Tf 1 0 0 1 72 {y} Tm ({a}) Tj 1 0 0 1 250 {y} Tm ({b}) Tj 1 0 0 1 400 {y} Tm ({c}) Tj ET\n"
        ));
    }
    let c_id = doc.add_object(Stream::new(lopdf::Dictionary::new(), content.into_bytes()));
    let page_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Page".to_vec())),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
        ),
        ("Resources", Object::Reference(res_id)),
        ("Contents", Object::Reference(c_id)),
    ]));
    doc.objects.insert(
        pages_id,
        Object::Dictionary(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Pages".to_vec())),
            ("Kids", Object::Array(vec![Object::Reference(page_id)])),
            ("Count", Object::Integer(1)),
        ])),
    );
    let cat_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Catalog".to_vec())),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", cat_id);
    doc.save(&p).unwrap();

    let text = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(text.contains("Quarterly statement"), "{text}");
    assert!(
        text.contains(
            "| Concept | Units | Amount |\n| --- | --- | --- |\n| Hosting | 12 | 480.00 |"
        ),
        "{text}"
    );
    assert!(text.contains("| Support plan | 4 | 1200.00 |"), "{text}");
}

#[tokio::test]
async fn docx_hyperlink_fields_and_equations() {
    let document = format!(
        r#"<w:document {W_NS} xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
<w:p><w:r><w:t xml:space="preserve">See </w:t></w:r>
<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.org/doc" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>
<w:r><w:t>the page</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t>.</w:t></w:r></w:p>
<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK \l "top" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>inside</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
<w:p><m:oMathPara><m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:sSup><m:e><m:r><m:t>b</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:den></m:f><m:r><m:t>=</m:t></m:r>
<m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr><m:sub><m:r><m:t>i=1</m:t></m:r></m:sub><m:sup><m:r><m:t>n</m:t></m:r></m:sup><m:e><m:r><m:t>α</m:t></m:r></m:e></m:nary>
<m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg/><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad></m:oMath></m:oMathPara></w:p>
</w:body></w:document>"#
    );
    let p = write_zip("fields.docx", &[("word/document.xml", &document)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.contains("See [the page](https://example.org/doc)."),
        "{md}"
    );
    assert!(
        md.contains("\ninside\n") || md.ends_with("inside") || md.contains("inside\n\n"),
        "{md}"
    );
    assert!(!md.contains("](top)") && !md.contains("HYPERLINK"), "{md}");
    assert!(
        md.contains(r"$$\frac{a}{b^{2}}=\sum _{i=1}^{n} {\alpha }\sqrt{x}$$"),
        "{md}"
    );
}

#[tokio::test]
async fn xlsx_merged_cells_are_repeated_and_charts_listed() {
    let workbook = r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Q" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels = r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Region</t></is></c><c r="B1" t="inlineStr"><is><t>2026</t></is></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>North</t></is></c><c r="B2"><v>5</v></c></row>
<row r="3"><c r="B3"><v>7</v></c></row>
</sheetData><mergeCells count="1"><mergeCell ref="A2:A3"/></mergeCells></worksheet>"#;
    let sheet_rels = r#"<Relationships><Relationship Id="rId1" Type="http://x/drawing" Target="../drawings/drawing1.xml"/></Relationships>"#;
    let drawing_rels = r#"<Relationships><Relationship Id="rId1" Type="http://x/chart" Target="../charts/chart1.xml"/></Relationships>"#;
    let chart = r#"<c:chartSpace xmlns:c="c" xmlns:a="a"><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>Sales</a:t></a:r></a:p></c:rich></c:tx></c:title>
<c:plotArea><c:barChart><c:ser><c:tx><c:strRef><c:f>Q!$B$1</c:f><c:strCache><c:pt idx="0"><c:v>2026</c:v></c:pt></c:strCache></c:strRef></c:tx>
<c:cat><c:strRef><c:strCache><c:pt idx="0"><c:v>North</c:v></c:pt></c:strCache></c:strRef></c:cat>
<c:val><c:numRef><c:numCache><c:pt idx="0"><c:v>12</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>"#;
    let p = write_zip(
        "merged.xlsx",
        &[
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/worksheets/sheet1.xml", sheet),
            ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels),
            ("xl/drawings/_rels/drawing1.xml.rels", drawing_rels),
            ("xl/charts/chart1.xml", chart),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(md.contains("| North | 5 |\n| North | 7 |"), "{md}");
    assert!(md.contains("**Chart: Sales**"), "{md}");
    assert!(
        md.contains("| Category | 2026 |\n| --- | --- |\n| North | 12 |"),
        "{md}"
    );
}

fn write_cfb(name: &str, streams: &[(&str, Vec<u8>)]) -> std::path::PathBuf {
    let (stem, ext) = name.rsplit_once('.').unwrap();
    let p = std::env::temp_dir().join(format!(
        "loors-{stem}-{}.{ext}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut cf = cfb::create(&p).unwrap();
    for (path, bytes) in streams {
        let mut s = cf.create_stream(path).unwrap();
        s.write_all(bytes).unwrap();
    }
    cf.flush().unwrap();
    p
}

#[tokio::test]
async fn legacy_doc_text_links_and_tables() {
    let text = "Title\rHello \u{13} HYPERLINK \"https://e.org\" \u{14}site\u{15} end\rA\u{7}B\u{7}\u{7}C\u{7}D\u{7}\u{7}";
    let text_bytes: Vec<u8> = text.chars().map(|c| c as u8).collect();
    let mut word = vec![0u8; 0x400];
    word[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
    word[0x4C..0x50].copy_from_slice(&(text.chars().count() as u32).to_le_bytes());
    word[0x1A2..0x1A6].copy_from_slice(&0u32.to_le_bytes()); // fcClx
    word[0x1A6..0x1AA].copy_from_slice(&21u32.to_le_bytes()); // lcbClx
    word.extend_from_slice(&text_bytes);
    // Clx: type 2, length 16, PlcPcd with one piece starting at byte 0x400 (compressed text).
    let mut clx = vec![2u8];
    clx.extend_from_slice(&16u32.to_le_bytes());
    clx.extend_from_slice(&0u32.to_le_bytes());
    clx.extend_from_slice(&(text.chars().count() as u32).to_le_bytes());
    clx.extend_from_slice(&[0, 0]);
    clx.extend_from_slice(&(0x4000_0000u32 | (0x400 * 2)).to_le_bytes());
    clx.extend_from_slice(&[0, 0]);
    let p = write_cfb("legacy.doc", &[("/WordDocument", word), ("/0Table", clx)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.starts_with("Title\n\nHello [site](https://e.org) end\n\n"),
        "{md}"
    );
    assert!(md.contains("| A | B |\n| --- | --- |\n| C | D |"), "{md}");
}

fn ppt_record(ver: u8, instance: u16, kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = ((instance << 4) | u16::from(ver)).to_le_bytes().to_vec();
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

#[tokio::test]
async fn legacy_ppt_slides_outline_text_and_notes() {
    let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let mut persist = vec![0u8; 20];
    persist[12..16].copy_from_slice(&256u32.to_le_bytes());
    let outline = ppt_record(
        0xF,
        0,
        0x0FF0,
        &[
            ppt_record(0, 0, 0x03F3, &persist),
            ppt_record(0, 0, 0x0F9F, &1u32.to_le_bytes()),
            ppt_record(0, 0, 0x0FA8, b"point a\rpoint b"),
        ]
        .concat(),
    );
    let slide = ppt_record(
        0xF,
        0,
        0x03EE,
        &[
            ppt_record(0, 0, 0x0F9F, &0u32.to_le_bytes()),
            ppt_record(0, 0, 0x0FA0, &utf16("Opening")),
            ppt_record(0, 0, 0x0F9E, &0u32.to_le_bytes()),
        ]
        .concat(),
    );
    let mut notes_atom = 256u32.to_le_bytes().to_vec();
    notes_atom.extend_from_slice(&[0, 0, 0, 0]);
    let notes = ppt_record(
        0xF,
        0,
        0x03F0,
        &[
            ppt_record(0, 0, 0x03F1, &notes_atom),
            ppt_record(0, 0, 0x0F9F, &2u32.to_le_bytes()),
            ppt_record(0, 0, 0x0FA8, b"remember the demo"),
        ]
        .concat(),
    );
    let document = ppt_record(0xF, 0, 0x03E8, &outline);
    let stream = [document, slide, notes].concat();
    let p = write_cfb("legacy.ppt", &[("/PowerPoint Document", stream)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert_eq!(
        md,
        "## Slide 1\n\n### Opening\n\n- point a\n- point b\n\n### Notes\n\nremember the demo"
    );
}

#[tokio::test]
async fn legacy_xls_sheets_become_tables() {
    fn rec(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend_from_slice(&(body.len() as u16).to_le_bytes());
        out.extend_from_slice(body);
        out
    }
    fn bof(kind: u16) -> Vec<u8> {
        let mut b = 0x0600u16.to_le_bytes().to_vec();
        b.extend_from_slice(&kind.to_le_bytes());
        b.extend_from_slice(&[0u8; 12]);
        rec(0x0809, &b)
    }
    fn label(row: u16, col: u16, text: &str) -> Vec<u8> {
        let mut b = row.to_le_bytes().to_vec();
        b.extend_from_slice(&col.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&(text.len() as u16).to_le_bytes());
        b.push(0);
        b.extend_from_slice(text.as_bytes());
        rec(0x0204, &b)
    }
    fn number(row: u16, col: u16, value: f64) -> Vec<u8> {
        let mut b = row.to_le_bytes().to_vec();
        b.extend_from_slice(&col.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&value.to_le_bytes());
        rec(0x0203, &b)
    }
    let globals_without_sheet = |offset: u32| -> Vec<u8> {
        let mut sheet = offset.to_le_bytes().to_vec();
        sheet.extend_from_slice(&[0, 0, 5, 0]);
        sheet.extend_from_slice(b"Stock");
        [
            bof(0x0005),
            rec(0x0042, &1252u16.to_le_bytes()),
            rec(0x0085, &sheet),
            rec(0x000A, &[]),
        ]
        .concat()
    };
    let globals_len = globals_without_sheet(0).len() as u32;
    let mut dims = 0u32.to_le_bytes().to_vec();
    dims.extend_from_slice(&2u32.to_le_bytes());
    dims.extend_from_slice(&0u16.to_le_bytes());
    dims.extend_from_slice(&2u16.to_le_bytes());
    dims.extend_from_slice(&0u16.to_le_bytes());
    let sheet = [
        bof(0x0010),
        rec(0x0200, &dims),
        label(0, 0, "Item"),
        label(0, 1, "Qty"),
        label(1, 0, "Tea"),
        number(1, 1, 3.0),
        rec(0x000A, &[]),
    ]
    .concat();
    let stream = [globals_without_sheet(globals_len), sheet].concat();
    let p = write_cfb("legacy.xls", &[("/Workbook", stream)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(md.starts_with("## Stock\n"), "{md}");
    assert!(
        md.contains("| Item | Qty |\n| --- | --- |\n| Tea | 3 |"),
        "{md}"
    );
}

#[tokio::test]
async fn text_files_are_read_in_the_character_set_they_were_saved_in() {
    let dir = tempfile::tempdir().unwrap();
    let utf16: Vec<u8> = "\u{feff}Año;1"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for (name, bytes) in [
        ("excel.csv", b"A\xf1o;1".to_vec()),
        ("unicode.csv", utf16.clone()),
        ("mark.txt", "\u{feff}Año;1".as_bytes().to_vec()),
        ("plain.txt", "Año;1".as_bytes().to_vec()),
        ("notes.txt", utf16),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            read_document_or_text(&path).await.unwrap(),
            "Año;1",
            "{name}"
        );
    }
    let path = dir.path().join("image.txt");
    fs::write(&path, b"\x89PNG\0\0\xff").unwrap();
    assert!(read_document_or_text(&path).await.is_err());
}

#[tokio::test]
async fn xlsx_lengths_of_time_and_escaped_characters_are_read_as_excel_shows_them() {
    let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" s="1"><v>1.5625</v></c><c r="B1" s="2"><v>1.5625</v></c><c r="C1" s="3"><v>0.25</v></c><c r="D1" t="inlineStr"><is><t>a_x005F_x0041_ _x0041_ snake_xray</t></is></c></row></sheetData></worksheet>"#;
    let p = write_zip(
        "hours.xlsx",
        &[
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="r"><sheets><sheet name="S" r:id="r1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            ("xl/worksheets/sheet1.xml", sheet),
            (
                "xl/styles.xml",
                r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="[h]:mm"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="46"/><xf numFmtId="20"/></cellXfs></styleSheet>"#,
            ),
        ],
    );
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.contains("| 37:30:00 | 37:30:00 | 06:00:00 | a_x0041_ A snake_xray |"),
        "{md}"
    );
}

#[tokio::test]
async fn docx_rows_and_cells_inside_content_controls_are_read() {
    let cell = |t: &str| format!("<w:tc><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>");
    let document = format!(
        r#"<w:document {W_NS}><w:body><w:tbl><w:tr>{}{}</w:tr><w:sdt><w:sdtContent><w:tr>{}<w:sdt><w:sdtContent>{}</w:sdtContent></w:sdt></w:tr></w:sdtContent></w:sdt></w:tbl></w:body></w:document>"#,
        cell("Item"),
        cell("Price"),
        cell("Tea"),
        cell("3")
    );
    let p = write_zip("controls.docx", &[("word/document.xml", &document)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(
        md.contains("| Item | Price |\n| --- | --- |\n| Tea | 3 |"),
        "{md}"
    );
}

#[tokio::test]
async fn odt_cells_keep_their_lists_and_inner_tables() {
    let content = r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:table="tb"><office:body><office:text>
<table:table><table:table-row><table:table-cell><text:p>Tasks</text:p><text:list><text:list-item><text:p>one</text:p></text:list-item><text:list-item><text:p>two</text:p></text:list-item></text:list></table:table-cell><table:table-cell><table:table><table:table-row><table:table-cell><text:p>x</text:p></table:table-cell><table:table-cell><text:p>y</text:p></table:table-cell></table:table-row></table:table></table:table-cell></table:table-row></table:table>
</office:text></office:body></office:document-content>"#;
    let p = write_zip("cells.odt", &[("content.xml", content)]);
    let md = read_document_or_text(&p).await.unwrap();
    let _ = fs::remove_file(&p);
    assert!(md.contains("| Tasks<br>• one<br>• two | x / y |"), "{md}");
}

#[test]
fn a_page_range_past_the_end_says_so_in_one_language() {
    assert_eq!(
        slice_document_pages("--- [Page 1] ---\nx", Some(3), None),
        "No pages found in range 3..end."
    );
}
