//! Adds and updates rows of an `.xlsx` that someone else designed. Only the XML of the cells
//! that change is rewritten: styles, formulas, charts and every other part stay as they were.
//!
//! The first row with a value names the columns. With a key column, an item whose key is already
//! in the sheet updates that row; the rest go after the last row. A table or filter that ends at
//! the data grows with it. Formulas of the row above are not copied into new rows.

use quick_xml::events::{BytesStart, Event};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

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

/// An element with its attributes and where it sits in the text.
#[derive(Clone)]
struct Element {
    attrs: Vec<(String, String)>,
    start: usize,
    /// End of the opening tag.
    open_end: usize,
    end: usize,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn attributes(tag: &BytesStart<'_>) -> Vec<(String, String)> {
    tag.attributes()
        .flatten()
        .filter_map(|attr| {
            let value = attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()?;
            Some((attr.key.as_ref().to_string(), value.into_owned()))
        })
        .collect()
}

/// Every element with this local name, outermost only.
fn elements(xml: &str, name: &str) -> Result<Vec<Element>, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut found = Vec::new();
    let mut open: Option<(Element, usize)> = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|e| format!("Invalid XML in the workbook: {e}"))?;
        let end = reader.buffer_position() as usize;
        let element = |tag: &BytesStart<'_>| Element {
            attrs: attributes(tag),
            start,
            open_end: end,
            end,
        };
        match event {
            Event::Start(tag) if local(tag.name().as_ref()) == name => match &mut open {
                Some((_, depth)) => *depth += 1,
                None => open = Some((element(&tag), 0)),
            },
            Event::Empty(tag) if open.is_none() && local(tag.name().as_ref()) == name => {
                found.push(element(&tag));
            }
            Event::End(tag) if local(tag.name().as_ref()) == name => match open.take() {
                Some((mut element, 0)) => {
                    element.end = end;
                    found.push(element);
                }
                Some((element, depth)) => open = Some((element, depth - 1)),
                None => {}
            },
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

/// The text inside every element with this local name.
fn text_of(xml: &str, name: &str) -> Result<String, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut out, mut depth) = (String::new(), 0usize);
    loop {
        match reader
            .read_event()
            .map_err(|e| format!("Invalid XML in the workbook: {e}"))?
        {
            Event::Start(tag) if local(tag.name().as_ref()) == name => depth += 1,
            Event::End(tag) if local(tag.name().as_ref()) == name => depth -= 1,
            Event::Text(text) if depth > 0 => out.push_str(&text),
            Event::GeneralRef(r) if depth > 0 => {
                if r.is_char_ref() {
                    if let Ok(Some(ch)) = r.resolve_char_ref() {
                        out.push(ch);
                    }
                } else {
                    out.push_str(match &*r {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

fn shared_strings(xml: &str) -> Result<Vec<String>, String> {
    elements(xml, "si")?
        .iter()
        .map(|si| text_of(&xml[si.start..si.end], "t"))
        .collect()
}

/// The cell formats (indexes into `cellXfs`) that show a number as a date.
fn date_styles(xml: &str) -> Result<BTreeSet<usize>, String> {
    let custom: BTreeSet<String> = elements(xml, "numFmt")?
        .iter()
        .filter(|f| super::docs::is_date_code(f.attr("formatCode").unwrap_or_default()))
        .filter_map(|f| f.attr("numFmtId").map(str::to_string))
        .collect();
    let Some(list) = elements(xml, "cellXfs")?.into_iter().next() else {
        return Ok(BTreeSet::new());
    };
    Ok(elements(&xml[list.start..list.end], "xf")?
        .iter()
        .enumerate()
        .filter(|(_, xf)| {
            let id = xf.attr("numFmtId").unwrap_or("0");
            matches!(id.parse::<u32>(), Ok(14..=22 | 45..=47)) || custom.contains(id)
        })
        .map(|(index, _)| index)
        .collect())
}

fn resolve(folder: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let mut parts: Vec<&str> = folder.split('/').collect();
    for step in target.split('/') {
        match step {
            ".." => {
                parts.pop();
            }
            "." => {}
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn sheet_part(book: &str, links: &str, wanted: &str) -> Result<String, String> {
    let sheets = elements(book, "sheet")?;
    let chosen = if wanted.is_empty() {
        sheets.first()
    } else {
        sheets.iter().find(|s| {
            s.attr("name")
                .is_some_and(|n| n.to_lowercase() == wanted.to_lowercase())
        })
    };
    let Some(chosen) = chosen else {
        let names: Vec<&str> = sheets.iter().filter_map(|s| s.attr("name")).collect();
        return Err(format!(
            "There is no sheet '{wanted}'. The workbook has: {}",
            names.join(", ")
        ));
    };
    let id = chosen
        .attrs
        .iter()
        .find(|(key, _)| local(key) == "id" && key.contains(':'))
        .map(|(_, value)| value.as_str())
        .ok_or("The sheet has no link to its data")?;
    elements(links, "Relationship")?
        .iter()
        .find(|r| r.attr("Id") == Some(id))
        .and_then(|r| r.attr("Target"))
        .map(|target| resolve("xl", target))
        .ok_or_else(|| "The sheet has no link to its data".to_string())
}

/// `B7` as column 1 (from 0) and row 7.
fn cell_ref(text: &str) -> Option<(usize, usize)> {
    let letters: String = text.chars().take_while(char::is_ascii_alphabetic).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let column = letters.chars().fold(0usize, |n, c| {
        n * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1)
    });
    Some((column - 1, text[letters.len()..].parse().ok()?))
}

fn column_letters(mut index: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.reverse();
    String::from_utf8_lossy(&letters).into_owned()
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
                "inlineStr" => text_of(&raw, "t")?,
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

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' => out.push(ch),
            '\r' => out.push_str("&#13;"),
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

fn new_cell(
    prefix: &str,
    at: &str,
    style: Option<&str>,
    value: &Value,
    dates: &BTreeSet<usize>,
) -> Result<Cell, String> {
    let s = style.map(|s| format!(" s=\"{s}\"")).unwrap_or_default();
    let open = format!("<{prefix}c r=\"{at}\"{s}");
    let number = |n: String| format!("{open}><{prefix}v>{n}</{prefix}v></{prefix}c>");
    let text = plain(value);
    if text.encode_utf16().count() > 32_767 {
        return Err("A cell exceeds 32,767 characters".into());
    }
    let is_date_cell = style
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|s| dates.contains(&s));
    let xml = match value {
        Value::Null => format!("{open}/>"),
        Value::Bool(b) => format!(
            "{open} t=\"b\"><{prefix}v>{}</{prefix}v></{prefix}c>",
            u8::from(*b)
        ),
        // Excel keeps 15 digits: longer identifiers stay text.
        Value::Number(_) if text.trim_start_matches('-').len() <= 15 || text.contains('.') => {
            number(text.clone())
        }
        _ => match super::spreadsheet::parse_iso_date(&text).filter(|_| is_date_cell) {
            Some((serial, _)) => number(serial.to_string()),
            None => format!(
                "{open} t=\"inlineStr\"><{prefix}is><{prefix}t xml:space=\"preserve\">{}</{prefix}t></{prefix}is></{prefix}c>",
                escape(&text)
            ),
        },
    };
    Ok(Cell {
        xml,
        style: style.map(str::to_string),
        value: text,
        formula: false,
    })
}

fn edit_sheet(
    xml: &str,
    shared: &[String],
    dates: &BTreeSet<usize>,
    key: &str,
    items: &[Map<String, Value>],
) -> Result<Edit, String> {
    let data = elements(xml, "sheetData")?
        .into_iter()
        .next()
        .ok_or("The sheet has no data section")?;
    let tag = &xml[data.start + 1..data.open_end];
    let prefix = tag
        .find("sheetData")
        .map_or("", |at| &tag[..at])
        .to_string();
    let mut rows = read_rows(xml, shared)?;

    let (&header_row, header) = rows
        .iter()
        .find(|(_, row)| has_value(row))
        .ok_or("The sheet is empty: its first row must name the columns")?;
    let mut columns: HashMap<String, Vec<usize>> = HashMap::new();
    let mut names = Vec::new();
    for (&column, cell) in &header.cells {
        let name = cell.value.trim();
        if !name.is_empty() {
            names.push(name.to_string());
            columns.entry(name.to_lowercase()).or_default().push(column);
        }
    }
    let column_of = |name: &str| match columns.get(&name.trim().to_lowercase()).map(Vec::as_slice) {
        Some([one]) => Ok(*one),
        Some(_) => Err(format!("Two columns are called '{name}'")),
        None => Err(format!(
            "The sheet has no column '{name}'. It has: {}",
            names.join(", ")
        )),
    };
    let targets = items
        .iter()
        .map(|item| {
            item.iter()
                .map(|(name, value)| Ok((column_of(name)?, name.as_str(), value)))
                .collect::<Result<Vec<_>, String>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let key_column = (!key.is_empty()).then(|| column_of(key)).transpose()?;

    let old_last = rows
        .iter()
        .filter(|(_, row)| has_value(row))
        .map(|(&n, _)| n)
        .max()
        .unwrap_or(header_row);
    let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
    if let Some(column) = key_column {
        for (&number, row) in rows.range(header_row + 1..) {
            if let Some(cell) = row.cells.get(&column).filter(|c| !c.value.is_empty()) {
                by_key.entry(normal(&cell.value)).or_default().push(number);
                let in_date_style = cell
                    .style
                    .as_deref()
                    .and_then(|s| s.parse::<usize>().ok())
                    .is_some_and(|s| dates.contains(&s));
                let stored = match cell.value.trim().parse::<f64>() {
                    Ok(serial) => in_date_style.then(|| date_key(serial)),
                    Err(_) => written_date_key(&cell.value),
                };
                if let Some(stored) = stored {
                    by_key.entry(stored).or_default().push(number);
                }
            }
        }
    }

    let (mut last, mut added, mut updated) = (old_last, 0, BTreeSet::new());
    for fields in &targets {
        let wanted = match key_column {
            Some(column) => {
                let value = fields
                    .iter()
                    .find(|(c, ..)| *c == column)
                    .map(|(.., v)| plain(v))
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| format!("Every row needs a value for the key column '{key}'"))?;
                Some(written_date_key(&value).unwrap_or_else(|| {
                    let text = normal(&value);
                    // Too fine to compare by the millisecond: in a date column it is the exact
                    // day number.
                    super::spreadsheet::parse_iso_date(value.trim())
                        .map(|(serial, _)| normal(&serial.to_string()))
                        .filter(|number| !by_key.contains_key(&text) && by_key.contains_key(number))
                        .unwrap_or(text)
                }))
            }
            None => None,
        };
        let found = wanted.as_ref().and_then(|k| by_key.get(k));
        let number = match found.map(Vec::as_slice) {
            Some([one]) => {
                if *one <= old_last {
                    updated.insert(*one);
                }
                *one
            }
            Some(_) => {
                return Err(format!(
                    "Several rows have the same '{key}': it cannot tell which to update"
                ))
            }
            None => {
                last += 1;
                added += 1;
                if last > 1_048_576 {
                    return Err("The sheet is full".into());
                }
                if let Some(wanted) = wanted {
                    by_key.insert(wanted, vec![last]);
                }
                last
            }
        };
        // A new row takes the look of the one above it.
        let model: BTreeMap<usize, String> = if number > old_last {
            rows.get(&(number - 1))
                .filter(|_| number - 1 > header_row)
                .into_iter()
                .flat_map(|row| row.cells.iter())
                .filter_map(|(&c, cell)| Some((c, cell.style.clone()?)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let row = rows.entry(number).or_insert_with(|| Row {
            at: None,
            cells: BTreeMap::new(),
            changed: true,
        });
        row.changed = true;
        for (&column, style) in &model {
            let cell = row.cells.entry(column).or_default();
            if cell.xml.is_empty() {
                let at = format!("{}{number}", column_letters(column));
                *cell = new_cell(&prefix, &at, Some(style), &Value::Null, dates)?;
            }
        }
        for (column, name, value) in fields {
            let at = format!("{}{number}", column_letters(*column));
            let old = row.cells.get(column);
            if old.is_some_and(|c| c.formula) {
                return Err(format!(
                    "Cell {at} holds a formula: take '{name}' out of the data"
                ));
            }
            let style = old.and_then(|c| c.style.clone());
            let cell = new_cell(&prefix, &at, style.as_deref(), value, dates)?;
            row.cells.insert(*column, cell);
        }
    }

    Ok(Edit {
        xml: write_sheet(xml, &data, &prefix, &rows, old_last, last)?,
        added,
        updated: updated.len(),
        old_last,
        new_last: last,
    })
}

fn row_xml(prefix: &str, number: usize, row: &Row) -> String {
    let mut attrs = format!(" r=\"{number}\"");
    if let Some(at) = &row.at {
        for (name, value) in &at.attrs {
            // `spans` is a hint that would now be wrong.
            if name != "r" && name != "spans" {
                attrs.push_str(&format!(
                    " {name}=\"{}\"",
                    escape(value).replace('"', "&quot;")
                ));
            }
        }
    }
    let cells: String = row.cells.values().map(|c| c.xml.as_str()).collect();
    format!("<{prefix}row{attrs}>{cells}</{prefix}row>")
}

/// `A1:C3` ending at `old_last` now ends at `new_last`.
fn grown_range(range: &str, old_last: usize, new_last: usize) -> Option<String> {
    let (from, to) = range.split_once(':')?;
    let (column, row) = cell_ref(to)?;
    (row >= old_last && row < new_last)
        .then(|| format!("{from}:{}{new_last}", column_letters(column)))
}

/// Replaces the `ref` of the given element, if it ends where the data ended.
fn grow_ref(xml: &str, name: &str, old_last: usize, new_last: usize) -> Result<String, String> {
    let mut out = xml.to_string();
    for element in elements(xml, name)?.into_iter().rev() {
        let Some(range) = element.attr("ref") else {
            continue;
        };
        if let Some(grown) = grown_range(range, old_last, new_last) {
            let tag = xml[element.start..element.open_end]
                .replace(&format!("ref=\"{range}\""), &format!("ref=\"{grown}\""));
            out.replace_range(element.start..element.open_end, &tag);
        }
    }
    Ok(out)
}

fn write_sheet(
    xml: &str,
    data: &Element,
    prefix: &str,
    rows: &BTreeMap<usize, Row>,
    old_last: usize,
    new_last: usize,
) -> Result<String, String> {
    let mut body = String::new();
    let self_closing = data.open_end == data.end;
    let close_at = if self_closing {
        data.end
    } else {
        xml[..data.end]
            .rfind("</")
            .ok_or("The sheet has no data section")?
    };
    let mut copied = data.open_end;
    let mut pending = rows.iter().filter(|(_, r)| r.at.is_none()).peekable();
    for (&number, row) in rows.iter().filter(|(_, r)| r.at.is_some()) {
        let Some(at) = &row.at else { continue };
        body.push_str(&xml[copied..at.start]);
        while let Some((&n, new)) = pending.peek().copied().filter(|(&n, _)| n < number) {
            body.push_str(&row_xml(prefix, n, new));
            pending.next();
        }
        if row.changed {
            body.push_str(&row_xml(prefix, number, row));
        } else {
            body.push_str(&xml[at.start..at.end]);
        }
        copied = at.end;
    }
    for (&number, row) in pending {
        body.push_str(&row_xml(prefix, number, row));
    }
    if !self_closing {
        body.push_str(&xml[copied..close_at]);
    }
    let out = format!(
        "{}<{prefix}sheetData>{body}</{prefix}sheetData>{}",
        &xml[..data.start],
        &xml[data.end..]
    );
    let out = grow_ref(&out, "autoFilter", old_last, new_last)?;
    grow_ref(&out, "dimension", old_last, new_last)
}

/// A table that ends where the data ended takes the new rows in.
fn grow_table(xml: &str, edit: &Edit) -> Result<Option<String>, String> {
    if edit.new_last == edit.old_last {
        return Ok(None);
    }
    let Some(table) = elements(xml, "table")?.into_iter().next() else {
        return Ok(None);
    };
    let Some(range) = table.attr("ref") else {
        return Ok(None);
    };
    if grown_range(range, edit.old_last, edit.new_last).is_none() {
        return Ok(None);
    }
    if table.attr("totalsRowCount").is_some_and(|n| n != "0") {
        return Err("The table has a totals row: turn it off in Excel to let rows be added".into());
    }
    let out = grow_ref(xml, "autoFilter", edit.old_last, edit.new_last)?;
    grow_ref(&out, "table", edit.old_last, edit.new_last).map(Some)
}

#[cfg(test)]
mod tests;
