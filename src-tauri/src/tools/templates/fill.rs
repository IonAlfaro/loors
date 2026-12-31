//! Fills a Word or Excel template with data.

use super::patterns::{
    fill_sheet_xml, fill_word_xml, force_recalculation, is_word_part, read_entry, shared_strings,
    Kind, MAX_ENTRIES, MAX_PART_BYTES, MAX_TEMPLATE_BYTES,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

pub(super) fn is_sheet(name: &str) -> bool {
    name.starts_with("xl/worksheets/") && name.ends_with(".xml")
}

/// Copies `template` to `output` with the placeholders filled in. Returns the values the data lacked.
pub fn fill_file(template: &Path, output: &Path, data: &Value) -> Result<BTreeSet<String>, String> {
    let kind = match template
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("docx") => Kind::Word,
        Some("xlsx") => Kind::Excel,
        _ => return Err("The template must be a .docx or .xlsx file".into()),
    };
    let meta = std::fs::metadata(template).map_err(|e| format!("Cannot open the template: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_TEMPLATE_BYTES {
        return Err("The template is not a file or is larger than 20 MiB".into());
    }
    let mut archive = zip::ZipArchive::new(
        std::fs::File::open(template).map_err(|e| format!("Cannot open the template: {e}"))?,
    )
    .map_err(|e| match crate::tools::docs::is_ole_file(template) {
        true => crate::tools::docs::PROTECTED.to_string(),
        false => format!("The template is not a valid document: {e}"),
    })?;
    if archive.len() > MAX_ENTRIES {
        return Err("The template has too many parts".into());
    }
    let shared = match kind {
        Kind::Excel => match archive.by_name("xl/sharedStrings.xml") {
            Ok(mut entry) => shared_strings(&String::from_utf8_lossy(&read_entry(
                &mut entry,
                MAX_PART_BYTES,
            )?)),
            Err(_) => Vec::new(),
        },
        Kind::Word => Vec::new(),
    };
    let mut missing = BTreeSet::new();
    let mut out = zip::ZipWriter::new(
        std::fs::File::create(output).map_err(|e| format!("Cannot write the document: {e}"))?,
    );
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry
            .name()
            .map_err(|e| format!("Invalid part name: {e}"))?
            .into_owned();
        if entry.is_dir() {
            out.add_directory(name, options)
                .map_err(|e| e.to_string())?;
            continue;
        }
        let bytes = read_entry(&mut entry, MAX_PART_BYTES)?;
        total += bytes.len() as u64;
        if total > 4 * MAX_PART_BYTES {
            return Err("The template expands to too much data".into());
        }
        let bytes = match (kind, name.as_str()) {
            (Kind::Word, n) if is_word_part(n) => {
                fill_word_xml(&String::from_utf8_lossy(&bytes), data, &mut missing)?.into_bytes()
            }
            (Kind::Excel, n) if is_sheet(n) => fill_sheet_xml(
                &String::from_utf8_lossy(&bytes),
                &shared,
                data,
                &mut missing,
            )
            .into_bytes(),
            (Kind::Excel, "xl/workbook.xml") => {
                force_recalculation(&String::from_utf8_lossy(&bytes)).into_bytes()
            }
            _ => bytes,
        };
        out.start_file(name, options).map_err(|e| e.to_string())?;
        out.write_all(&bytes)
            .map_err(|e| format!("Cannot write the document: {e}"))?;
    }
    out.finish()
        .map_err(|e| format!("Cannot write the document: {e}"))?;
    Ok(missing)
}

/// The node's entry point: template and output are paths inside the workspace; `data` is a JSON object.
pub(crate) async fn fill_template(
    workspace: &str,
    template: &str,
    path: &str,
    data: Value,
    allow_missing: bool,
) -> Result<String, String> {
    let template_path = super::super::resolve_safe_path(workspace, template)?;
    let ext = template_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(&ext))
    {
        return Err(format!(
            "The output path must end in .{ext}, like the template."
        ));
    }
    if !data.is_object() {
        return Err("The data to fill the template must be a JSON object".into());
    }
    let target = super::super::resolve_safe_path(workspace, path)?;
    if target.exists() {
        return Err("The output file already exists".into());
    }
    let parent = target.parent().ok_or("Invalid output path")?.to_path_buf();
    std::fs::create_dir_all(&parent)
        .map_err(|e| format!("Cannot create the output folder: {e}"))?;
    let shown = path.to_string();
    tokio::task::spawn_blocking(move || {
        let staged = tempfile::Builder::new()
            .prefix(".loors-fill-")
            .suffix(&format!(".{ext}"))
            .tempfile_in(&parent)
            .map_err(|e| e.to_string())?;
        let missing = fill_file(&template_path, staged.path(), &data)?;
        if !missing.is_empty() && !allow_missing {
            let list: Vec<String> = missing.into_iter().take(20).collect();
            return Err(format!(
                "The data has no value for: {}. Nothing was written.",
                list.join(", ")
            ));
        }
        staged
            .persist_noclobber(&target)
            .map_err(|e| format!("Cannot save the document: {}", e.error))?;
        Ok(format!("Document created from the template: {shown}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::templates::patterns::merge_split_placeholders;
    use serde_json::json;
    use std::io::Read;

    fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in entries {
            out.start_file(*name, options).unwrap();
            out.write_all(body.as_bytes()).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    fn para(runs: &[&str]) -> String {
        let runs: String = runs
            .iter()
            .map(|t| format!("<w:r><w:rPr><w:b/></w:rPr><w:t>{t}</w:t></w:r>"))
            .collect();
        format!("<w:p>{runs}</w:p>")
    }

    #[test]
    fn placeholders_split_over_runs_are_whole_again_and_keep_the_first_run_format() {
        let xml = format!(
            "<w:body>{}</w:body>",
            para(&["Dear {{cus", "tomer.na", "me}},", " total {{total|number}}"])
        );
        let merged = merge_split_placeholders(&xml);
        assert!(
            merged.contains("{{customer.name}}") && merged.contains("{{total|number}}"),
            "{merged}"
        );
        assert_eq!(
            merged.matches("<w:rPr><w:b/></w:rPr>").count(),
            4,
            "runs and their formatting stay"
        );
        let mut missing = BTreeSet::new();
        let out = fill_word_xml(
            &xml,
            &json!({"customer": {"name": "Ana & Co"}, "total": "1.234,5"}),
            &mut missing,
        )
        .unwrap();
        assert!(
            out.contains("Dear Ana &amp; Co<") && out.contains("total 1234.50"),
            "{out}"
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn table_rows_repeat_per_item_and_missing_values_are_reported() {
        let row = |cells: &[&str]| {
            format!(
                "<w:tr><w:trPr/>{}</w:tr>",
                cells
                    .iter()
                    .map(|c| format!("<w:tc>{}</w:tc>", para(&[c])))
                    .collect::<String>()
            )
        };
        let xml = format!(
            "<w:tbl>{}{}{}</w:tbl>{}",
            row(&["Item", "Qty"]),
            row(&["{{#each lines}}{{item.name}}", "{{item.qty}} ({{index}})"]),
            row(&["Total", "{{count}}"]),
            para(&["{{nope}} {{lines.1.name|upper}}"])
        );
        let mut missing = BTreeSet::new();
        let data =
            json!({"lines": [{"name": "Bolt", "qty": 3}, {"name": "Nut", "qty": 10}], "count": 2});
        let out = fill_word_xml(&xml, &data, &mut missing).unwrap();
        assert_eq!(out.matches("<w:tr>").count(), 4, "header + 2 items + total");
        for expected in ["Bolt", "3 (1)", "Nut", "10 (2)", "NUT"] {
            assert!(out.contains(expected), "{expected}: {out}");
        }
        assert!(!out.contains("#each") && !out.contains("{{"));
        assert_eq!(missing.into_iter().collect::<Vec<_>>(), ["nope"]);
        // A loop over something that is not a list is reported and drops the row instead of guessing.
        let mut missing = BTreeSet::new();
        let out = fill_word_xml(&xml, &json!({"lines": "x", "count": 1}), &mut missing).unwrap();
        assert_eq!(out.matches("<w:tr>").count(), 2);
        assert!(missing.contains("lines (a list)"));
        // Line breaks in a value become Word line breaks.
        let out = fill_word_xml(
            &para(&["{{address}}"]),
            &json!({"address": "Calle 1\nMadrid"}),
            &mut BTreeSet::new(),
        )
        .unwrap();
        assert!(out.contains("Calle 1</w:t><w:br/><w:t xml:space=\"preserve\">Madrid"));
    }

    #[test]
    fn excel_cells_become_numbers_or_text_and_formulas_are_left_alone() {
        let shared = shared_strings(
            r#"<sst><si><t>Invoice {{number}}</t></si><si><t>{{total|number}}</t></si><si><r><t>{{supplier}}</t></r></si><si><t>plain</t></si></sst>"#,
        );
        assert_eq!(shared.len(), 4);
        let sheet = r#"<sheetData><row r="1"><c r="A1" s="2" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="s"><v>3</v></c><c r="E1"><f>SUM(B1:B2)</f><v>0</v></c><c r="F1" s="9"/><c r="G1" t="inlineStr"><is><t>{{count}}</t></is></c></row></sheetData>"#;
        let mut missing = BTreeSet::new();
        let out = fill_sheet_xml(
            sheet,
            &shared,
            &json!({"number": "F-7", "total": "1.234,56", "supplier": "A&B", "count": 4}),
            &mut missing,
        );
        assert!(out.contains(r#"<c r="A1" s="2" t="inlineStr"><is><t xml:space="preserve">Invoice F-7</t></is></c>"#), "{out}");
        assert!(out.contains(r#"<c r="B1"><v>1234.56</v></c>"#), "{out}");
        assert!(out.contains("A&amp;B"));
        assert!(
            out.contains(r#"<c r="D1" t="s"><v>3</v></c>"#),
            "untouched cells stay as they were"
        );
        assert!(out.contains("<f>SUM(B1:B2)</f>") && out.contains(r#"<c r="F1" s="9"/>"#));
        assert!(
            out.contains(r#"<c r="G1"><v>4</v></c>"#),
            "a JSON number in an inline-string cell becomes a number"
        );
        assert!(missing.is_empty());
        let number = fill_sheet_xml(
            r#"<c r="A1" t="s"><v>1</v></c>"#,
            &shared,
            &json!({"total": 12.5}),
            &mut BTreeSet::new(),
        );
        assert_eq!(number, r#"<c r="A1"><v>12.5</v></c>"#);
    }

    #[test]
    fn values_are_only_text_whatever_they_hold() {
        let xml = format!(
            "<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>",
            para(&["{{#each lines}}{{item}}"])
        );
        let mut missing = BTreeSet::new();
        let data = json!({"lines": ["use {{secret}} here", "page\u{c}break\u{0}"], "secret": "S"});
        let out = fill_word_xml(&xml, &data, &mut missing).unwrap();
        assert!(out.contains("use &#123;&#123;secret}} here"), "{out}");
        assert!(out.contains("pagebreak"), "{out}");
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn long_numbers_and_empty_shared_texts_fill_the_right_cell() {
        let shared = shared_strings("<sst><si/><si><t>{{account}}</t></si></sst>");
        assert_eq!(shared, ["", "{{account}}"]);
        let out = fill_sheet_xml(
            r#"<c r="A1" t="s"><v>1</v></c>"#,
            &shared,
            &json!({"account": 1234567890123456789u64}),
            &mut BTreeSet::new(),
        );
        assert!(out.contains(">1234567890123456789</t>"), "{out}");
    }

    #[test]
    fn workbooks_recalculate_on_open() {
        assert!(
            force_recalculation(r#"<workbook><sheets/><calcPr calcId="1"/></workbook>"#)
                .contains(r#"<calcPr calcId="1" fullCalcOnLoad="1"/>"#)
        );
        assert_eq!(
            force_recalculation(r#"<workbook><calcPr fullCalcOnLoad="0" iterate="1"/></workbook>"#)
                .matches("fullCalcOnLoad")
                .count(),
            1
        );
        let inserted = force_recalculation(r#"<workbook><sheets/><extLst/></workbook>"#);
        assert!(inserted.find("<calcPr").unwrap() < inserted.find("<extLst").unwrap());
        assert!(force_recalculation("<workbook><sheets/></workbook>")
            .ends_with(r#"<calcPr fullCalcOnLoad="1"/></workbook>"#));
    }

    #[test]
    fn whole_files_are_filled_and_everything_else_is_copied_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "<w:document><w:body>{}</w:body></w:document>",
            para(&["Hola {{na", "me}}"])
        );
        let docx = zip_of(&[
            ("[Content_Types].xml", "<Types/>"),
            ("word/document.xml", &body),
            ("word/styles.xml", "<styles>{{keep}}</styles>"),
            ("word/footer1.xml", &para(&["Page {{ref}}"])),
        ]);
        std::fs::write(dir.path().join("t.docx"), docx).unwrap();
        let missing = fill_file(
            &dir.path().join("t.docx"),
            &dir.path().join("o.docx"),
            &json!({"name": "Ana", "ref": "R-1"}),
        )
        .unwrap();
        assert!(missing.is_empty());
        let text =
            crate::tools::docs::read_document_or_text_sync(&dir.path().join("o.docx")).unwrap();
        assert!(text.contains("Hola Ana"), "{text}");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(dir.path().join("o.docx")).unwrap()).unwrap();
        let mut read = |name: &str| {
            let mut s = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut s)
                .unwrap();
            s
        };
        assert_eq!(read("word/styles.xml"), "<styles>{{keep}}</styles>");
        assert!(read("word/footer1.xml").contains("Page R-1"));

        let xlsx = zip_of(&[
            ("xl/workbook.xml", "<workbook><sheets/></workbook>"),
            ("xl/sharedStrings.xml", "<sst><si><t>{{who}}</t></si></sst>"),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        std::fs::write(dir.path().join("t.xlsx"), xlsx).unwrap();
        let missing = fill_file(
            &dir.path().join("t.xlsx"),
            &dir.path().join("o.xlsx"),
            &json!({}),
        )
        .unwrap();
        assert_eq!(missing.into_iter().collect::<Vec<_>>(), ["who"]);
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(dir.path().join("o.xlsx")).unwrap()).unwrap();
        let mut book = String::new();
        archive
            .by_name("xl/workbook.xml")
            .unwrap()
            .read_to_string(&mut book)
            .unwrap();
        assert!(book.contains(r#"fullCalcOnLoad="1""#));
        assert!(fill_file(
            &dir.path().join("t.docx"),
            &dir.path().join("o.txt"),
            &json!({})
        )
        .is_ok());
        assert!(fill_file(
            &dir.path().join("nothing.pdf"),
            &dir.path().join("o.pdf"),
            &json!({})
        )
        .is_err());
    }

    #[tokio::test]
    async fn the_node_refuses_to_write_a_document_with_holes_or_over_an_existing_file() {
        let ws = tempfile::tempdir().unwrap();
        let docx = zip_of(&[(
            "word/document.xml",
            &format!("<w:body>{}</w:body>", para(&["{{a}} {{b}}"])),
        )]);
        std::fs::write(ws.path().join("t.docx"), docx).unwrap();
        let root = ws.path().to_str().unwrap();
        let err = fill_template(root, "t.docx", "out/o.docx", json!({"a": 1}), false)
            .await
            .unwrap_err();
        assert!(
            err.contains("b") && err.contains("Nothing was written"),
            "{err}"
        );
        assert!(!ws.path().join("out/o.docx").exists());
        assert!(
            fill_template(root, "t.docx", "out/o.docx", json!({"a": 1}), true)
                .await
                .is_ok()
        );
        assert!(
            fill_template(root, "t.docx", "out/o.docx", json!({"a": 1, "b": 2}), false)
                .await
                .unwrap_err()
                .contains("already exists")
        );
        assert!(fill_template(root, "t.docx", "out/o.pdf", json!({}), true)
            .await
            .is_err());
        assert!(fill_template(root, "../t.docx", "o2.docx", json!({}), true)
            .await
            .is_err());
        assert!(fill_template(root, "t.docx", "o3.docx", json!([1]), true)
            .await
            .is_err());
    }
}
