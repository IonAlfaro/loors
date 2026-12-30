//! Creates Excel workbooks and CSV files.

use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const PACKAGE_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

/// Cell formats: 0 default, 1 header (bold, shaded, bottom border), 2 date, 3 date and time,
/// 4 wrapped text for multi-line values.
const STYLES: &str = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="2"><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd"/><numFmt numFmtId="165" formatCode="yyyy\-mm\-dd\ hh:mm"/></numFmts>
<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>
<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFE8EEF5"/><bgColor indexed="64"/></patternFill></fill></fills>
<borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border><border><left/><right/><top/><bottom style="thin"><color rgb="FF94A3B8"/></bottom><diagonal/></border></borders>
<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
<cellXfs count="5">
<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1"><alignment vertical="center" wrapText="1"/></xf>
<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
<xf numFmtId="165" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
</cellXfs>
<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>
</styleSheet>"#;

const STYLE_HEADER: u8 = 1;
const STYLE_DATE: u8 = 2;
const STYLE_DATETIME: u8 = 3;
const STYLE_WRAP: u8 = 4;

#[derive(Clone, Copy)]
pub(crate) enum TableFormat {
    Excel,
    Csv(Separator),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Separator {
    Comma,
    /// What Excel expects where the comma is the decimal mark, so decimals are written with it.
    Semicolon,
}

impl Separator {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "" | "," => Ok(Self::Comma),
            ";" => Ok(Self::Semicolon),
            other => Err(format!("The CSV separator must be , or ; (not '{other}')")),
        }
    }
}

/// One sheet to write: its name, the JSON rows and optional column order.
pub(crate) struct SheetSpec {
    pub name: String,
    pub rows: Value,
    pub columns: Option<Value>,
}

pub(crate) async fn create_table(
    workspace: &str,
    path: &str,
    rows: Value,
    columns: Option<Value>,
    format: TableFormat,
) -> Result<String, String> {
    let sheets = vec![SheetSpec {
        name: "Data".into(),
        rows,
        columns,
    }];
    create_sheets(workspace, path, sheets, format).await
}

/// Creates an .xlsx with several sheets from `[{ "name", "rows", "columns"? }, ...]`.
pub(crate) async fn create_workbook(
    workspace: &str,
    path: &str,
    sheets: Value,
) -> Result<String, String> {
    let list = sheets
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or("`sheets` must be a non-empty list of {name, rows, columns?}.")?;
    if list.len() > 64 {
        return Err("A workbook can have at most 64 sheets here.".into());
    }
    let mut specs = Vec::new();
    for (index, sheet) in list.iter().enumerate() {
        let name = sheet
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Sheet{}", index + 1));
        specs.push(SheetSpec {
            name,
            rows: sheet.get("rows").cloned().unwrap_or(Value::Null),
            columns: sheet.get("columns").cloned(),
        });
    }
    create_sheets(workspace, path, specs, TableFormat::Excel).await
}

async fn create_sheets(
    workspace: &str,
    path: &str,
    sheets: Vec<SheetSpec>,
    format: TableFormat,
) -> Result<String, String> {
    let extension = match format {
        TableFormat::Excel => "xlsx",
        TableFormat::Csv(_) => "csv",
    };
    if !Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        return Err(format!("The output path must end in .{extension}."));
    }
    let target = super::resolve_safe_path(workspace, path)?;
    let destination = target.clone();
    let staged = tokio::task::spawn_blocking(move || stage_table(&target, sheets, format))
        .await
        .map_err(|error| error.to_string())??;
    staged
        .persist_noclobber(destination)
        .map_err(|error| format!("Could not save the .{extension} file: {}", error.error))?;
    Ok(path.to_owned())
}

/// Rows and column order of one sheet, validated.
type ResolvedSheet<'a> = (Vec<String>, Vec<&'a Map<String, Value>>);

fn resolve_sheet<'a>(
    rows: &'a Value,
    columns: &Option<Value>,
    format: TableFormat,
) -> Result<ResolvedSheet<'a>, String> {
    let rows = rows
        .as_array()
        .ok_or("A JSON list of objects was expected.")?;
    if matches!(format, TableFormat::Excel) && rows.len() > 1_048_575 {
        return Err("Excel supports up to 1,048,575 data rows with a header.".into());
    }
    let rows = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            row.as_object()
                .ok_or_else(|| format!("Row {} must be a JSON object.", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut columns = columns
        .clone()
        .map(serde_json::from_value::<Vec<String>>)
        .transpose()
        .map_err(|error| format!("Invalid columns: {error}"))?
        .unwrap_or_default();
    if columns.is_empty() {
        // JSON objects are key-sorted maps here, so this is alphabetical; callers pass
        // `columns` when the order matters.
        let mut seen = BTreeSet::new();
        for row in &rows {
            for key in row.keys() {
                if seen.insert(key.clone()) {
                    columns.push(key.clone());
                }
            }
        }
    }
    if matches!(format, TableFormat::Excel) && columns.len() > 16_384 {
        return Err("Excel allows up to 16,384 columns.".into());
    }
    if columns.iter().collect::<BTreeSet<_>>().len() != columns.len() {
        return Err("Columns must be unique.".into());
    }
    Ok((columns, rows))
}

fn valid_sheet_name(name: &str) -> Result<(), String> {
    let length = name.encode_utf16().count();
    if length == 0 || length > 31 {
        return Err(format!("Sheet name '{name}' must have 1 to 31 characters."));
    }
    if name.contains(['[', ']', ':', '*', '?', '/', '\\'])
        || name.starts_with('\'')
        || name.ends_with('\'')
    {
        return Err(format!(
            "Sheet name '{name}' cannot contain [ ] : * ? / \\ or start or end with an apostrophe."
        ));
    }
    Ok(())
}

fn stage_table(
    path: &Path,
    sheets: Vec<SheetSpec>,
    format: TableFormat,
) -> Result<tempfile::NamedTempFile, String> {
    let mut resolved = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for sheet in &sheets {
        if matches!(format, TableFormat::Excel) {
            valid_sheet_name(&sheet.name)?;
            if names.contains(&sheet.name.to_lowercase()) {
                return Err(format!("Sheet name '{}' is repeated.", sheet.name));
            }
            names.push(sheet.name.to_lowercase());
        }
        let (columns, rows) = resolve_sheet(&sheet.rows, &sheet.columns, format)?;
        resolved.push((sheet.name.as_str(), (columns, rows)));
    }

    let parent = path.parent().ok_or("The path needs a parent directory.")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create the destination folder: {error}"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("Could not prepare the file: {error}"))?;
    match format {
        TableFormat::Excel => write_workbook(staged.as_file_mut(), &resolved),
        TableFormat::Csv(separator) => match resolved.first() {
            Some((_, (columns, rows))) => write_csv(staged.as_file_mut(), rows, columns, separator),
            None => Ok(()),
        },
    }
    .map_err(|error| format!("Could not generate the file: {error}"))?;
    Ok(staged)
}

fn write_csv(
    file: &mut std::fs::File,
    rows: &[&Map<String, Value>],
    columns: &[String],
    separator: Separator,
) -> io::Result<()> {
    let mut writer = io::BufWriter::new(file);
    // Without this mark Excel on Windows reads accents as another encoding. A plain ASCII file
    // reads the same everywhere and goes without it.
    let ascii = |value: &Value| match value {
        Value::String(text) => text.is_ascii(),
        other => other.to_string().is_ascii(),
    };
    if !columns.iter().all(|c| c.is_ascii())
        || !rows
            .iter()
            .all(|row| columns.iter().filter_map(|c| row.get(c)).all(ascii))
    {
        writer.write_all("\u{feff}".as_bytes())?;
    }
    if !columns.is_empty() {
        write_csv_row(&mut writer, columns.iter().map(String::as_str), separator)?;
        for row in rows {
            let values = columns.iter().map(|key| match row.get(key) {
                None | Some(Value::Null) => std::borrow::Cow::Borrowed(""),
                Some(Value::String(text)) => std::borrow::Cow::Borrowed(text.as_str()),
                Some(Value::Number(number)) if separator == Separator::Semicolon => {
                    std::borrow::Cow::Owned(number.to_string().replace('.', ","))
                }
                Some(value) => std::borrow::Cow::Owned(value.to_string()),
            });
            write_csv_row(&mut writer, values, separator)?;
        }
    }
    writer.flush()
}

fn write_csv_row(
    writer: &mut impl Write,
    fields: impl IntoIterator<Item = impl AsRef<str>>,
    separator: Separator,
) -> io::Result<()> {
    let separator = match separator {
        Separator::Comma => ',',
        Separator::Semicolon => ';',
    };
    for (index, field) in fields.into_iter().enumerate() {
        if index > 0 {
            write!(writer, "{separator}")?;
        }
        let field = field.as_ref();
        if field.is_empty() || field.contains([separator, '"', '\r', '\n']) {
            write!(writer, "\"{}\"", field.replace('"', "\"\""))?;
        } else {
            writer.write_all(field.as_bytes())?;
        }
    }
    writer.write_all(b"\r\n")
}

/// Column letters: 0 -> A, 26 -> AA.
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

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-03-15`, `2026-03-15T08:30` or `2026-03-15 08:30:15` as an Excel serial number.
/// Returns the serial and whether a time of day is part of it.
pub(crate) fn parse_iso_date(text: &str) -> Option<(f64, bool)> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1901..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > month_days[(month - 1) as usize]
    {
        return None;
    }
    let serial = (days_from_civil(year, month, day) + 25_569) as f64;
    if bytes.len() == 10 {
        return Some((serial, false));
    }
    if !matches!(bytes[10], b'T' | b' ') {
        return None;
    }
    let time = text[11..].trim_end_matches('Z');
    // Digits only: a number may also be read from `nan`, `-1` or `1e1`.
    let whole = |part: &str| -> Option<f64> {
        (!part.is_empty() && part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())?
    };
    let mut parts = time.split(':');
    let hours = whole(parts.next()?)?;
    let minutes = whole(parts.next()?)?;
    let seconds = match parts.next() {
        None => 0.0,
        Some(text) => match text.split_once('.') {
            None => whole(text)?,
            Some((units, decimals)) => {
                whole(units)?;
                (!decimals.is_empty() && decimals.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| text.parse::<f64>().ok())??
            }
        },
    };
    if parts.next().is_some() || hours >= 24.0 || minutes >= 60.0 || seconds >= 60.0 {
        return None;
    }
    Some((
        serial + (hours * 3600.0 + minutes * 60.0 + seconds) / 86_400.0,
        true,
    ))
}

fn column_width(columns: &[String], rows: &[&Map<String, Value>], column: usize) -> f64 {
    let key = &columns[column];
    let mut longest = key.chars().count();
    for row in rows.iter().take(200) {
        let length = match row.get(key) {
            Some(Value::String(text)) => text
                .lines()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0),
            Some(Value::Null) | None => 0,
            // Excel shows it in its own language: VERDADERO.
            Some(Value::Bool(_)) => 9,
            Some(other) => other.to_string().chars().count(),
        };
        longest = longest.max(length);
    }
    (longest as f64 * 1.15 + 2.0).clamp(8.0, 60.0)
}

fn write_workbook(file: &mut std::fs::File, sheets: &[(&str, ResolvedSheet)]) -> io::Result<()> {
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    let mut workbook = String::from(
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<bookViews><workbookView/></bookViews>
<sheets>"#,
    );
    let mut rels = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (index, (name, _)) in sheets.iter().enumerate() {
        let n = index + 1;
        content_types.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        workbook.push_str(&format!(
            r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#,
            xml_attr(name)
        ));
        rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
    }
    content_types.push_str("</Types>");
    workbook.push_str("</sheets></workbook>");
    rels.push_str(&format!(
        r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        sheets.len() + 1
    ));

    for (name, content) in [
        ("[Content_Types].xml", content_types.as_str()),
        ("_rels/.rels", PACKAGE_RELS),
        ("xl/workbook.xml", workbook.as_str()),
        ("xl/_rels/workbook.xml.rels", rels.as_str()),
        ("xl/styles.xml", STYLES),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(content.as_bytes())?;
    }
    for (index, (_, (columns, rows))) in sheets.iter().enumerate() {
        zip.start_file(format!("xl/worksheets/sheet{}.xml", index + 1), options)?;
        write_sheet(&mut zip, columns, rows)?;
    }
    zip.finish()?;
    Ok(())
}

fn xml_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn write_sheet(
    zip: &mut impl Write,
    columns: &[String],
    rows: &[&Map<String, Value>],
) -> io::Result<()> {
    write!(
        zip,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>
<sheetFormatPr defaultRowHeight="15"/>"#
    )?;
    if !columns.is_empty() {
        write!(zip, "<cols>")?;
        for column in 0..columns.len() {
            write!(
                zip,
                r#"<col min="{0}" max="{0}" width="{1:.1}" customWidth="1"/>"#,
                column + 1,
                column_width(columns, rows, column)
            )?;
        }
        write!(zip, "</cols>")?;
    }
    write!(zip, "<sheetData>")?;
    if !columns.is_empty() {
        write!(zip, "<row r=\"1\">")?;
        for column in columns {
            write_text(zip, column, STYLE_HEADER)?;
        }
        write!(zip, "</row>")?;
    }
    for (index, row) in rows.iter().enumerate() {
        write!(zip, "<row r=\"{}\">", index + 2)?;
        for column in columns {
            match row.get(column) {
                Some(Value::Number(number)) => {
                    let text = number.to_string();
                    if (number.is_i64() || number.is_u64())
                        && text.trim_start_matches('-').len() > 15
                    {
                        write_text(zip, &text, 0)?;
                    } else {
                        write!(zip, "<c><v>{text}</v></c>")?;
                    }
                }
                Some(Value::Bool(value)) => {
                    write!(zip, "<c t=\"b\"><v>{}</v></c>", u8::from(*value))?
                }
                Some(Value::String(value)) => match parse_iso_date(value) {
                    Some((serial, with_time)) => write!(
                        zip,
                        "<c s=\"{}\"><v>{serial}</v></c>",
                        if with_time {
                            STYLE_DATETIME
                        } else {
                            STYLE_DATE
                        }
                    )?,
                    None => write_text(
                        zip,
                        value,
                        if value.contains('\n') { STYLE_WRAP } else { 0 },
                    )?,
                },
                Some(Value::Array(_) | Value::Object(_)) => {
                    write_text(zip, &row[column].to_string(), 0)?
                }
                None | Some(Value::Null) => write!(zip, "<c></c>")?,
            }
        }
        write!(zip, "</row>")?;
    }
    write!(zip, "</sheetData>")?;
    if !columns.is_empty() && !rows.is_empty() {
        write!(
            zip,
            r#"<autoFilter ref="A1:{}{}"/>"#,
            column_letters(columns.len() - 1),
            rows.len() + 1
        )?;
    }
    write!(zip, "</worksheet>")
}

fn write_text(writer: &mut impl Write, value: &str, style: u8) -> io::Result<()> {
    if value.encode_utf16().count() > 32_767 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A cell exceeds 32,767 characters.",
        ));
    }
    if style == 0 {
        write!(writer, r#"<c t="inlineStr"><is><t xml:space="preserve">"#)?;
    } else {
        write!(
            writer,
            r#"<c s="{style}" t="inlineStr"><is><t xml:space="preserve">"#
        )?;
    }
    for (index, ch) in value.char_indices() {
        match ch {
            '&' => writer.write_all(b"&amp;")?,
            '<' => writer.write_all(b"&lt;")?,
            '>' => writer.write_all(b"&gt;")?,
            '\r' => writer.write_all(b"&#13;")?,
            '_' if value.as_bytes().get(index..index + 7).is_some_and(|part| {
                part[1] == b'x' && part[2..6].iter().all(u8::is_ascii_hexdigit) && part[6] == b'_'
            }) =>
            {
                writer.write_all(b"_x005F_")?
            }
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {
                write!(writer, "_x{:04X}_", ch as u32)?;
            }
            _ => write!(writer, "{ch}")?,
        }
    }
    write!(writer, "</t></is></c>")
}
