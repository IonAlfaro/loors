//! Generated workbooks and CSV files.

use super::spreadsheet::*;
use serde_json::json;
use std::io::Read;

fn part(path: &std::path::Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut out = String::new();
    archive
        .by_name(name)
        .unwrap_or_else(|_| panic!("missing {name}"))
        .read_to_string(&mut out)
        .unwrap();
    out
}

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

#[tokio::test]
async fn workbook_has_styles_widths_filter_dates_and_several_sheets() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let sheets = json!([
        {"name": "Sales", "rows": [
            {"zeta": "first key", "alpha": "2026-03-15", "when": "2026-03-15T08:30", "n": 1.5, "ok": true},
            {"zeta": "line\nbreak", "alpha": "not a date", "when": null, "n": 2, "ok": false}
        ]},
        {"name": "Q&A", "rows": [{"question": "why", "answer": "because"}], "columns": ["answer", "question"]}
    ]);
    let path = create_workbook(workspace, "out/book.xlsx", sheets)
        .await
        .unwrap();
    let file = dir.path().join(&path);
    for name in [
        "[Content_Types].xml",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/sheet2.xml",
    ] {
        well_formed(&part(&file, name));
    }
    let sheet1 = part(&file, "xl/worksheets/sheet1.xml");
    assert!(sheet1.contains("<autoFilter ref=\"A1:E3\"/>"), "{sheet1}");
    assert!(sheet1.contains("<cols>") && sheet1.contains("customWidth=\"1\""));
    assert!(
        sheet1.contains("<c s=\"2\"><v>46096</v></c>"),
        "date serial: {sheet1}"
    );
    assert!(
        sheet1.contains("<c s=\"3\"><v>46096.354166666664</v></c>"),
        "{sheet1}"
    );
    assert!(sheet1.contains("s=\"1\" t=\"inlineStr\""), "styled header");
    assert!(part(&file, "xl/workbook.xml").contains("name=\"Q&amp;A\""));

    // Our own reader sees sheets, all columns (alphabetical without `columns`) and real dates.
    let text = crate::tools::docs::read_document_or_text(&file)
        .await
        .unwrap();
    assert!(text.contains("## Sales"), "{text}");
    assert!(text.contains("| alpha | n | ok | when | zeta |"), "{text}");
    assert!(
        text.contains("| 2026-03-15 | 1.5 | TRUE | 2026-03-15 08:30 | first key |"),
        "{text}"
    );
    assert!(
        text.contains("## Q&A")
            && text.contains("| answer | question |\n| --- | --- |\n| because | why |"),
        "{text}"
    );
}

#[tokio::test]
async fn bad_sheets_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    for sheets in [
        json!([]),
        json!([{"name": "a/b", "rows": []}]),
        json!([{"name": "x".repeat(32), "rows": []}]),
        json!([{"name": "Dup", "rows": []}, {"name": "dup", "rows": []}]),
        json!([{"name": "NoRows"}]),
    ] {
        assert!(
            create_workbook(workspace, "bad.xlsx", sheets.clone())
                .await
                .is_err(),
            "{sheets}"
        );
    }
    assert!(!dir.path().join("bad.xlsx").exists());
    // A single sheet through the old entry point still works.
    let rows = json!([{"a": 1}]);
    create_table(workspace, "one.xlsx", rows, None, TableFormat::Excel)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_csv_with_accents_is_marked_as_utf8_for_excel() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    for (name, rows, marked) in [
        ("a.csv", json!([{"name": "Peña"}]), true),
        ("b.csv", json!([{"año": 1}]), true),
        ("c.csv", json!([{"name": "Ana", "n": 1}]), false),
    ] {
        create_table(
            workspace,
            name,
            rows,
            None,
            TableFormat::Csv(Separator::Comma),
        )
        .await
        .unwrap();
        let bytes = std::fs::read(dir.path().join(name)).unwrap();
        assert_eq!(bytes.starts_with("\u{feff}".as_bytes()), marked, "{name}");
    }
}

#[tokio::test]
async fn a_semicolon_csv_writes_decimals_with_a_comma() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let rows = json!([{"a": 1234.5, "b": "x;y", "c": "1.5, z", "d": -2}]);
    let separator = Separator::parse(";").unwrap();
    create_table(workspace, "s.csv", rows, None, TableFormat::Csv(separator))
        .await
        .unwrap();
    // Only numbers change: text stays as it came.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("s.csv")).unwrap(),
        "a;b;c;d\r\n1234,5;\"x;y\";1.5, z;-2\r\n"
    );
    assert!(Separator::parse("").is_ok_and(|s| s == Separator::Comma));
    assert!(Separator::parse("tab").is_err());
}
