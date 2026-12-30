//! Adds and updates rows of an `.xlsx` that someone else designed. Only the XML of the cells
//! that change is rewritten: styles, formulas, charts and every other part stay as they were.
//!
//! The first row with a value names the columns. With a key column, an item whose key is already
//! in the sheet updates that row; the rest go after the last row. A table or filter that ends at
//! the data grows with it. Formulas of the row above are not copied into new rows.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

mod edit;
mod xml;
use edit::{edit_sheet, grow_table};
use xml::{
    cell_ref, column_letters, date_styles, elements, resolve, shared_strings, sheet_part, text_of,
    Element,
};

mod remote;
mod sheets;

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_PART_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000;
const MAX_ITEMS: usize = 10_000;

/// One write at a time, so two runs cannot drop each other's rows.
static WRITING: Mutex<()> = Mutex::new(());

pub(crate) async fn write_rows(
    workspace: &str,
    path: &str,
    sheet: &str,
    key: &str,
    rows: Value,
) -> Result<String, String> {
    if !is_xlsx(path) {
        return Err("Rows can only be added to an .xlsx file".into());
    }
    let file = super::resolve_safe_path(workspace, path)?;
    let items = row_items(rows)?;
    let (sheet, key, shown) = (sheet.to_string(), key.to_string(), path.to_string());
    tokio::task::spawn_blocking(move || {
        if items.is_empty() {
            return Ok(format!("No rows to write: {shown}"));
        }
        let _guard = WRITING.lock().map_err(|_| "Excel writer unavailable")?;
        let (added, updated) = edit_file(&file, sheet.trim(), key.trim(), &items)?;
        Ok(report(added, updated, &shown))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The same for a workbook kept in OneDrive or SharePoint, or a Google Sheet, named by its link.
pub(crate) async fn write_remote_rows(
    account: &str,
    link: &str,
    sheet: &str,
    key: &str,
    rows: Value,
) -> Result<String, String> {
    let items = row_items(rows)?;
    if crate::connections::preset_of(account)? == "google" {
        return sheets::write_rows(sheets::API, account, link, sheet, key, items).await;
    }
    remote::write_rows(super::graph_files::GRAPH, account, link, sheet, key, items).await
}

fn is_xlsx(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
}

fn report(added: usize, updated: usize, shown: &str) -> String {
    format!("Excel updated: {added} rows added, {updated} updated: {shown}")
}

fn row_items(rows: Value) -> Result<Vec<Map<String, Value>>, String> {
    let items = match rows {
        Value::Array(items) => items,
        item @ Value::Object(_) => vec![item],
        _ => return Err("The data must be a JSON object or a list of objects".into()),
    };
    if items.len() > MAX_ITEMS {
        return Err(format!("At most {MAX_ITEMS} rows at once"));
    }
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(map) => Ok(map),
            _ => Err("Every row must be a JSON object".to_string()),
        })
        .collect()
}

/// Excel and LibreOffice leave a marker beside a workbook they have open.
fn is_open_elsewhere(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    file.with_file_name(format!("~${name}")).exists()
        || file.with_file_name(format!(".~lock.{name}#")).exists()
}

fn edit_file(
    file: &Path,
    sheet: &str,
    key: &str,
    items: &[Map<String, Value>],
) -> Result<(usize, usize), String> {
    let meta = std::fs::metadata(file).map_err(|e| format!("Cannot open the workbook: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err("The workbook is not a file or is larger than 20 MiB".into());
    }
    if is_open_elsewhere(file) {
        return Err("The workbook is open in another program: close it and run again".into());
    }
    let mut archive = zip::ZipArchive::new(std::fs::File::open(file).map_err(|e| e.to_string())?)
        .map_err(|e| match super::docs::is_ole_file(file) {
        true => super::docs::PROTECTED.to_string(),
        false => format!("The file is not a valid workbook: {e}"),
    })?;
    if archive.len() > MAX_ENTRIES {
        return Err("The workbook has too many parts".into());
    }
    let mut part = |name: &str| -> Result<Option<String>, String> {
        let Ok(entry) = archive.by_name(name) else {
            return Ok(None);
        };
        let mut text = String::new();
        entry
            .take(MAX_PART_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("Cannot read {name}: {e}"))?;
        if text.len() as u64 > MAX_PART_BYTES {
            return Err("The workbook expands to too much data".into());
        }
        Ok(Some(text))
    };
    let book = part("xl/workbook.xml")?.ok_or("The file is not a valid workbook")?;
    let links = part("xl/_rels/workbook.xml.rels")?.ok_or("The file is not a valid workbook")?;
    let sheet_name = sheet_part(&book, &links, sheet)?;
    let from_1904 = elements(&book, "workbookPr")?
        .iter()
        .any(|pr| matches!(pr.attr("date1904"), Some("1" | "true")));
    let is_date = |v: &Value| {
        v.as_str()
            .is_some_and(|t| super::spreadsheet::parse_iso_date(t).is_some())
    };
    if from_1904 && items.iter().flat_map(Map::values).any(is_date) {
        return Err("This workbook counts its dates from 1904, as old Excel for Mac did, and dates written to it would be four years off: turn that off in Excel (Options, Advanced) and run again".into());
    }
    let xml = part(&sheet_name)?.ok_or("The sheet is missing from the file")?;
    let shared = match part("xl/sharedStrings.xml")? {
        Some(xml) => shared_strings(&xml)?,
        None => Vec::new(),
    };
    let dates = match part("xl/styles.xml")? {
        Some(xml) => date_styles(&xml)?,
        None => BTreeSet::new(),
    };
    let mut tables = Vec::new();
    let (folder, leaf) = sheet_name.rsplit_once('/').unwrap_or(("", &sheet_name));
    if let Some(rels) = part(&format!("{folder}/_rels/{leaf}.rels"))? {
        for element in elements(&rels, "Relationship")? {
            if element.attr("Type").is_some_and(|t| t.ends_with("/table")) {
                let name = resolve(folder, element.attr("Target").unwrap_or_default());
                if let Some(xml) = part(&name)? {
                    tables.push((name, xml));
                }
            }
        }
    }

    let edit = edit_sheet(&xml, &shared, &dates, key, items)?;
    let mut changed: HashMap<String, String> = HashMap::new();
    for (name, table) in tables {
        if let Some(grown) = grow_table(&table, &edit)? {
            changed.insert(name, grown);
        }
    }
    changed.insert(sheet_name, edit.xml);
    changed.insert(
        "xl/workbook.xml".into(),
        super::templates::force_recalculation(&book),
    );

    let parent = file.parent().ok_or("Invalid workbook path")?;
    let staged = tempfile::Builder::new()
        .prefix(".loors-rows-")
        .suffix(".xlsx")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    let cannot = |e: &dyn std::fmt::Display| format!("Cannot write the workbook: {e}");
    let mut out = zip::ZipWriter::new(staged.reopen().map_err(|e| cannot(&e))?);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| cannot(&e))?.into_owned();
        match changed.get(&name) {
            Some(text) => {
                drop(entry);
                out.start_file(name, options).map_err(|e| cannot(&e))?;
                out.write_all(text.as_bytes()).map_err(|e| cannot(&e))?;
            }
            None => out.raw_copy_file(entry).map_err(|e| cannot(&e))?,
        }
    }
    out.finish().map_err(|e| cannot(&e))?;
    // Windows does not let a file that is still open be replaced.
    drop(archive);
    std::fs::set_permissions(staged.path(), meta.permissions()).map_err(|e| cannot(&e))?;
    staged.persist(file).map_err(|e| {
        format!(
            "Cannot replace the workbook (is it open in Excel?): {}",
            e.error
        )
    })?;
    Ok((edit.added, edit.updated))
}

#[derive(Clone, Default)]
struct Cell {
    /// The element as it is, or as it will be written.
    xml: String,
    style: Option<String>,
    value: String,
    formula: bool,
}

struct Row {
    /// Where the row is now; `None` for one that does not exist yet.
    at: Option<Element>,
    cells: BTreeMap<usize, Cell>,
    changed: bool,
}

struct Edit {
    xml: String,
    added: usize,
    updated: usize,
    /// Last row with a value before and after.
    old_last: usize,
    new_last: usize,
}

fn read_rows(xml: &str, shared: &[String]) -> Result<BTreeMap<usize, Row>, String> {
    let mut rows = BTreeMap::new();
    let mut next_row = 1;
    for at in elements(xml, "row")? {
        let number = at
            .attr("r")
            .and_then(|r| r.parse().ok())
            .unwrap_or(next_row);
        next_row = number + 1;
        let inner = &xml[at.start..at.end];
        let mut cells = BTreeMap::new();
        let mut next_column = 0;
        for c in elements(inner, "c")? {
            let column = c.attr("r").and_then(cell_ref).map_or(next_column, |r| r.0);
            next_column = column + 1;
            let mut raw = inner[c.start..c.end].to_string();
            let kind = c.attr("t").unwrap_or("n");
            let value = match kind {
                "s" => text_of(&raw, "v")?
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| shared.get(i).cloned())
                    .unwrap_or_default(),
                "inlineStr" => super::docs::unescape_text(&text_of(&raw, "t")?),
                _ => text_of(&raw, "v")?,
            };
            // A rewritten row may gain cells, so every cell has to say where it is.
            if c.attr("r").is_none() {
                let after_name = raw.find([' ', '/', '>']).unwrap_or(raw.len());
                raw.insert_str(
                    after_name,
                    &format!(" r=\"{}{number}\"", column_letters(column)),
                );
            }
            cells.insert(
                column,
                Cell {
                    formula: !elements(&raw, "f")?.is_empty(),
                    style: c.attr("s").map(str::to_string),
                    value,
                    xml: raw,
                },
            );
        }
        rows.insert(
            number,
            Row {
                at: Some(at),
                cells,
                changed: false,
            },
        );
    }
    Ok(rows)
}

fn has_value(row: &Row) -> bool {
    row.cells.values().any(|c| c.formula || !c.value.is_empty())
}

/// How a key is compared: numbers by value, text without surrounding spaces.
fn normal(value: &str) -> String {
    let text = value.trim();
    // A bank account or a long invoice number: as a decimal number, those that differ only in the
    // last digits would be the same.
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.trim_start_matches('0').len() > 15 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return text.to_string();
    }
    match text.parse::<f64>() {
        Ok(number) if number.is_finite() => format!("{number}"),
        _ => text.to_string(),
    }
}

/// A key that is a date, whichever way it is written, compared to the millisecond. A date cell
/// holds a day number while the data brings `2026-03-15`.
fn date_key(serial: f64) -> String {
    format!("date {}", (serial * 86_400_000.0).round())
}

/// The key of a date written as text. One finer than a millisecond is only equal to itself.
fn written_date_key(text: &str) -> Option<String> {
    let text = text.trim();
    let decimals = text.rsplit_once('.').map_or(0, |(_, rest)| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    });
    let (serial, _) = super::spreadsheet::parse_iso_date(text)?;
    (decimals <= 3).then(|| date_key(serial))
}

fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests;
