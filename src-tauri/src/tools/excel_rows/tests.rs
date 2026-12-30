use super::xml::escape_cell;
use super::*;
use serde_json::json;

fn objects(rows: Value) -> Vec<Map<String, Value>> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_object().unwrap().clone())
        .collect()
}

/// A sheet as Excel writes it: shared strings, a date style, a formula and a table.
fn designed(path: &Path, totals: &str) {
    let parts = [
        (
            "xl/workbook.xml",
            r#"<workbook xmlns:r="r"><sheets><sheet name="Notes" sheetId="1" r:id="r1"/><sheet name="Expenses" sheetId="2" r:id="r2"/></sheets></workbook>"#.to_string(),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/><Relationship Id="r2" Target="/xl/worksheets/sheet2.xml"/></Relationships>"#.to_string(),
        ),
        ("xl/worksheets/sheet1.xml", "<worksheet><sheetData/></worksheet>".to_string()),
        (
            "xl/worksheets/sheet2.xml",
            r#"<worksheet><dimension ref="A1:D3"/><sheetData><row r="1" spans="1:4"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="s"><v>3</v></c></row><row r="2"><c r="A2"><v>100</v></c><c r="B2" s="1"><v>46000</v></c><c r="C2" t="s"><v>4</v></c><c r="D2"><f>A2*2</f><v>200</v></c></row><row r="3"><c r="A3" s="2"><v>101</v></c><c r="B3" s="1"><v>46001</v></c><c r="C3" t="s"><v>4</v></c></row></sheetData><autoFilter ref="A1:D3"/></worksheet>"#.to_string(),
        ),
        (
            "xl/worksheets/_rels/sheet2.xml.rels",
            r#"<Relationships><Relationship Id="t" Type="x/table" Target="../tables/table1.xml"/></Relationships>"#.to_string(),
        ),
        (
            "xl/tables/table1.xml",
            format!(r#"<table ref="A1:D3"{totals}><autoFilter ref="A1:D3"/></table>"#),
        ),
        (
            "xl/sharedStrings.xml",
            "<sst><si><t>Id</t></si><si><t>Date</t></si><si><t>Who &amp; why</t></si><si><t>Double</t></si><si><r><t>A</t></r><r><t>na</t></r></si></sst>".to_string(),
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="4"/></cellXfs></styleSheet>"#.to_string(),
        ),
        ("xl/charts/chart1.xml", "<untouched/>".to_string()),
    ];
    let mut out = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, body) in parts {
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(body.as_bytes()).unwrap();
    }
    out.finish().unwrap();
}

fn read(path: &Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut text = String::new();
    archive
        .by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

#[test]
fn rows_are_appended_and_updated_keeping_the_design() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gastos.xlsx");
    designed(&file, "");
    let rows = objects(json!([
        {"id": 101, "who & why": "Luis <taxi>"},
        {"Id": 102, "Date": "2026-03-15", "Who & why": "=HYPERLINK(\"x\")"},
        {"Id": 102, "Who & why": "corrected"},
    ]));
    assert_eq!(edit_file(&file, "expenses", "Id", &rows).unwrap(), (1, 1));
    let sheet = read(&file, "xl/worksheets/sheet2.xml");
    // The updated row keeps what was not in the data.
    assert!(
        sheet.contains(r#"<c r="B3" s="1"><v>46001</v></c>"#),
        "{sheet}"
    );
    assert!(sheet.contains("Luis &lt;taxi&gt;"));
    // The new row takes the styles above; the date is a date; text never becomes a formula.
    assert!(
        sheet.contains(r#"<c r="A4" s="2"><v>102</v></c>"#),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<c r="B4" s="1"><v>46096</v></c>"#),
        "{sheet}"
    );
    assert!(sheet.contains("corrected") && !sheet.contains("<f>HYPERLINK"));
    assert!(sheet.contains("<f>A2*2</f>") && sheet.matches("<f>").count() == 1);
    assert!(sheet.contains(r#"<autoFilter ref="A1:D4"/>"#));
    assert!(sheet.contains(r#"<dimension ref="A1:D4"/>"#));
    assert_eq!(
        read(&file, "xl/tables/table1.xml"),
        r#"<table ref="A1:D4"><autoFilter ref="A1:D4"/></table>"#
    );
    assert_eq!(read(&file, "xl/charts/chart1.xml"), "<untouched/>");
    // Running again with the same keys changes rows instead of repeating them.
    assert_eq!(edit_file(&file, "Expenses", "Id", &rows).unwrap(), (0, 2));
}

#[test]
fn nothing_is_written_when_something_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gastos.xlsx");
    designed(&file, "");
    let before = std::fs::read(&file).unwrap();
    let fails = |sheet: &str, key: &str, rows: Value| {
        edit_file(&file, sheet, key, &objects(rows)).unwrap_err()
    };
    assert!(fails("Expenses", "", json!([{"Amount": 1}])).contains("no column 'Amount'"));
    assert!(fails("Nope", "", json!([{"Id": 1}])).contains("Notes, Expenses"));
    assert!(fails("Expenses", "Id", json!([{"Date": "x"}])).contains("key column"));
    assert!(fails("Expenses", "Id", json!([{"Id": 100, "Double": 1}])).contains("formula"));
    assert!(fails("Expenses", "Who & why", json!([{"Who & why": "Ana"}])).contains("Several"));
    assert!(fails("", "", json!([{"Id": 1}])).contains("empty"));
    std::fs::write(dir.path().join("~$gastos.xlsx"), "").unwrap();
    assert!(fails("Expenses", "", json!([{"Id": 1}])).contains("open"));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    std::fs::remove_file(dir.path().join("~$gastos.xlsx")).unwrap();

    designed(&file, r#" totalsRowCount="1""#);
    assert!(fails("Expenses", "", json!([{"Id": 5}])).contains("totals row"));
}

#[tokio::test]
async fn a_workbook_made_here_grows_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    crate::tools::spreadsheet::create_workbook(
        workspace,
        "a.xlsx",
        json!([{"name": "Data", "rows": [{"name": "Ana", "total": 5}]}]),
    )
    .await
    .unwrap();
    let out = write_rows(
        workspace,
        "a.xlsx",
        "",
        "name",
        json!([{"name": "Ana", "total": 7}, {"name": "Luis", "total": 3}]),
    )
    .await
    .unwrap();
    assert!(out.contains("1 rows added, 1 updated"), "{out}");
    let text = crate::tools::docs::read_document_or_text_sync(&dir.path().join("a.xlsx")).unwrap();
    assert!(text.contains("Luis") && text.contains('7'), "{text}");
    assert!(write_rows(workspace, "../a.xlsx", "", "", json!({}))
        .await
        .is_err());
}

#[test]
fn a_date_key_finds_its_row_whichever_way_the_cell_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gastos.xlsx");
    designed(&file, "");
    // 46001 is 2025-12-10.
    let rows = objects(json!([
        {"Date": "2025-12-10", "Who & why": "seen"},
        {"Date": "2025-12-11", "Who & why": "new"},
    ]));
    assert_eq!(edit_file(&file, "Expenses", "Date", &rows).unwrap(), (1, 1));
    assert_eq!(edit_file(&file, "Expenses", "Date", &rows).unwrap(), (0, 2));
}

#[test]
fn formats_with_a_language_are_dates_and_quoted_words_are_not() {
    let styles = |code: &str| {
        date_styles(&format!(
            r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="{code}"/></numFmts><cellXfs><xf numFmtId="164"/></cellXfs></styleSheet>"#
        ))
        .unwrap()
        .contains(&0)
    };
    assert!(styles("[$-C0A]d mmm yyyy;@"));
    assert!(styles("dd/mm/yyyy"));
    assert!(!styles("0.00 &quot;días&quot;"));
    assert!(!styles("#,##0;[Red]-#,##0"));
}

#[test]
fn a_file_with_a_password_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("clave.xlsx");
    let mut bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    bytes.resize(1024, 0);
    std::fs::write(&file, bytes).unwrap();
    let rows = objects(json!([{"a": 1}]));
    let error = edit_file(&file, "", "", &rows).unwrap_err();
    assert!(error.contains("password"), "{error}");
    let error = crate::tools::docs::read_document_or_text_sync(&file).unwrap_err();
    assert!(error.contains("password"), "{error}");
}

#[test]
fn date_keys_written_as_text_match_themselves_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gastos.xlsx");
    designed(&file, "");
    // Text in a column without a date format, one with spaces around it.
    let rows = objects(json!([
        {"Who & why": " 2026-03-15 "},
        {"Who & why": "2026-03-15T08:30:15.100"},
        {"Who & why": "2026-03-15T08:30:15.200"},
        {"Who & why": "2026-03-15T08:30:15.2001"},
        {"Who & why": "2026-03-15T08:30:15.2002"},
    ]));
    let write = || edit_file(&file, "Expenses", "Who & why", &rows).unwrap();
    assert_eq!(write(), (5, 0));
    assert_eq!(write(), (0, 5));
}

#[test]
fn a_key_finer_than_a_millisecond_is_found_in_a_date_column() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gastos.xlsx");
    designed(&file, "");
    let rows = objects(json!([
        {"Date": "2026-03-15T08:30:15.123456"},
        {"Date": "2026-03-15T08:30:15.123556"},
    ]));
    let write = || edit_file(&file, "Expenses", "Date", &rows).unwrap();
    assert_eq!(write(), (2, 0));
    assert_eq!(write(), (0, 2));
}

#[test]
fn long_numbers_that_differ_in_the_last_digit_are_different_keys() {
    assert_ne!(
        normal("21000418401234567891"),
        normal("21000418401234567892")
    );
    assert_ne!(normal("-9007199254740993"), normal("-9007199254740992"));
    assert_eq!(normal(" 0042 "), normal("42.0"));
    assert_eq!(normal("1.1000000000000001"), normal("1.1"));

    let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Account</t></is></c><c r="B1" t="inlineStr"><is><t>Total</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>21000418401234567891</t></is></c><c r="B2"><v>1</v></c></row></sheetData></worksheet>"#;
    let edit = edit_sheet(
        sheet,
        &[],
        &BTreeSet::new(),
        "Account",
        &objects(json!([{"Account": "21000418401234567892", "Total": 5}])),
    )
    .unwrap();
    assert_eq!((edit.added, edit.updated), (1, 0));
    assert!(
        edit.xml.contains(r#"<c r="B2"><v>1</v></c>"#),
        "{}",
        edit.xml
    );
}

#[test]
fn text_that_looks_like_an_excel_escape_stays_as_it_is() {
    assert_eq!(
        escape_cell("a_x0041_ <b>\u{b}\n"),
        "a_x005F_x0041_ &lt;b&gt;_x000B_\n"
    );
    let shared = shared_strings(
        "<sst><si><t>a_x005F_x0041_</t><rPh sb=\"0\" eb=\"1\"><t>kana</t></rPh></si><si><t><![CDATA[x<y]]></t></si></sst>",
    )
    .unwrap();
    assert_eq!(shared, ["a_x0041_", "x<y"]);
}

#[test]
fn dates_are_not_written_four_years_off() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mac.xlsx");
    let mut out = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
    for (name, body) in [
        (
            "xl/workbook.xml",
            r#"<workbook xmlns:r="r"><workbookPr date1904="1"/><sheets><sheet name="S" sheetId="1" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Day</t></is></c></row></sheetData></worksheet>"#,
        ),
    ] {
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(body.as_bytes()).unwrap();
    }
    out.finish().unwrap();
    let error = edit_file(&file, "", "", &objects(json!([{"Day": "2026-03-15"}]))).unwrap_err();
    assert!(error.contains("1904"), "{error}");
    assert!(edit_file(&file, "", "", &objects(json!([{"Day": "Monday"}]))).is_ok());
}

#[test]
fn a_time_of_day_is_made_of_digits() {
    use crate::tools::spreadsheet::parse_iso_date;
    for text in [
        "2026-03-15Tnan:00",
        "2026-03-15T-1:30",
        "2026-03-15T1e1:30",
        "2026-03-15T10:inf",
        "2026-03-15T10:30:+5",
        "2026-03-15T10:30:5.",
        "2026-03-15T10.5:30",
    ] {
        assert_eq!(parse_iso_date(text), None, "{text}");
    }
    assert_eq!(
        parse_iso_date("2026-03-15T12:00:00.000Z"),
        parse_iso_date("2026-03-15 12:00")
    );
    assert!(parse_iso_date("2026-03-15T08:30:15.25").is_some());
}

#[tokio::test]
async fn two_sheets_whose_names_differ_only_in_case_are_refused() {
    let ws = tempfile::tempdir().unwrap();
    let sheets = json!([{"name": "Año", "rows": []}, {"name": "AÑO", "rows": []}]);
    let error =
        crate::tools::spreadsheet::create_workbook(ws.path().to_str().unwrap(), "a.xlsx", sheets)
            .await
            .unwrap_err();
    assert!(error.contains("repeated"), "{error}");
}
