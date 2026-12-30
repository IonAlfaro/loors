//! XLSX to Markdown: one GFM table per sheet with typed cells (dates, percentages, booleans).

use super::{
    chart_to_markdown, local, md_table, open_archive, read_entry, read_rels, read_xml,
    resolve_part, Archive, Elem, MAX_OUTPUT_BYTES,
};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum CellKind {
    General,
    Date,
    DateTime,
    Time,
    /// A length of time, which can be longer than a day: `[h]:mm`.
    Elapsed,
    Percent,
}

fn kind_from_builtin(id: u32) -> CellKind {
    match id {
        9 | 10 => CellKind::Percent,
        14..=17 => CellKind::Date,
        18..=21 | 45 | 47 => CellKind::Time,
        46 => CellKind::Elapsed,
        22 => CellKind::DateTime,
        _ => CellKind::General,
    }
}

/// Whether a number format shows a date, as `[$-C0A]d mmm yyyy` does and `0 "days"` does not.
pub(crate) fn is_date_code(code: &str) -> bool {
    matches!(kind_from_code(code), CellKind::Date | CellKind::DateTime)
}

fn kind_from_code(code: &str) -> CellKind {
    let lower = code.to_lowercase();
    if matches!(
        lower.trim(),
        "general" | "standard" | "estándar" | "normal" | "@"
    ) {
        return CellKind::General;
    }
    if ["[h]", "[hh]", "[m]", "[mm]", "[s]", "[ss]"]
        .iter()
        .any(|unit| lower.contains(unit))
    {
        return CellKind::Elapsed;
    }
    // Drop quoted literals, [color]/[locale] sections and escaped characters.
    let mut cleaned = String::new();
    let mut in_quote = false;
    let mut in_bracket = false;
    let mut escaped = false;
    for ch in lower.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' | '_' | '*' if !in_quote => escaped = true,
            '"' => in_quote = !in_quote,
            '[' if !in_quote => in_bracket = true,
            ']' if !in_quote => in_bracket = false,
            c if !in_quote && !in_bracket => cleaned.push(c),
            _ => {}
        }
    }
    if cleaned.contains('%') {
        return CellKind::Percent;
    }
    let has_date = cleaned.contains('y') || cleaned.contains('d');
    let has_time = cleaned.contains('h')
        || cleaned.contains('s')
        || (cleaned.contains('m') && cleaned.contains(':'));
    let has_month_only = cleaned.contains('m') && !has_time && !has_date;
    match (has_date || has_month_only, has_time) {
        (true, true) => CellKind::DateTime,
        (true, false) => CellKind::Date,
        (false, true) => CellKind::Time,
        _ => CellKind::General,
    }
}

fn parse_cell_kinds(styles: &Elem) -> Vec<CellKind> {
    let mut custom: HashMap<u32, CellKind> = HashMap::new();
    if let Some(fmts) = styles.child("numFmts") {
        for f in fmts.children().filter(|c| c.name == "numFmt") {
            if let (Some(id), Some(code)) = (
                f.attr("numFmtId").and_then(|v| v.parse::<u32>().ok()),
                f.attr("formatCode"),
            ) {
                custom.insert(id, kind_from_code(code));
            }
        }
    }
    styles
        .child("cellXfs")
        .map(|xfs| {
            xfs.children()
                .filter(|c| c.name == "xf")
                .map(|xf| {
                    let id = xf
                        .attr("numFmtId")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0);
                    custom
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| kind_from_builtin(id))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub(super) fn format_serial(serial: f64, kind: CellKind, date1904: bool) -> String {
    if kind == CellKind::Elapsed && serial.is_finite() {
        let secs = (serial.abs() * 86_400.0).round() as u64;
        return format!(
            "{}{:02}:{:02}:{:02}",
            if serial < 0.0 { "-" } else { "" },
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        );
    }
    let mut whole = serial.floor();
    let mut secs = ((serial - whole) * 86_400.0).round() as i64;
    if secs >= 86_400 {
        whole += 1.0;
        secs = 0;
    }
    let time = format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    );
    let time_short = if secs % 60 == 0 {
        time[..5].to_string()
    } else {
        time.clone()
    };
    if kind == CellKind::Time {
        return time;
    }
    let offset = if date1904 { 24_107.0 } else { 25_569.0 };
    let days = whole - offset;
    if !days.is_finite() || days.abs() > 3_000_000.0 {
        return trim_float(serial);
    }
    let (y, m, d) = civil_from_days(days as i64);
    let date = format!("{y:04}-{m:02}-{d:02}");
    if kind == CellKind::DateTime && secs != 0 {
        format!("{date} {time_short}")
    } else {
        date
    }
}

/// Shortest decimal form after dropping floating point noise (0.30000000000000004 -> 0.3).
pub(super) fn trim_float(x: f64) -> String {
    if !x.is_finite() {
        return x.to_string();
    }
    let rounded = format!("{x:.14e}").parse::<f64>().unwrap_or(x);
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        return format!("{}", rounded as i64);
    }
    rounded.to_string()
}

fn column_index(cell_ref: &str) -> Option<usize> {
    let letters: Vec<u8> = cell_ref
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .collect();
    if letters.is_empty() {
        return None;
    }
    Some(
        letters.iter().fold(0usize, |acc, b| {
            acc * 26 + usize::from(b.to_ascii_uppercase() - b'A' + 1)
        }) - 1,
    )
}

/// Excel writes some characters inside text as `_x000D_`, and `_x005F_` for an underscore that
/// would read as the start of one.
pub(crate) fn unescape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("_x") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let code = rest
            .get(2..6)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .filter(|_| rest.as_bytes().get(6) == Some(&b'_'))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .and_then(char::from_u32);
        match code {
            Some(ch) => {
                out.push(ch);
                rest = &rest[7..];
            }
            None => {
                out.push_str("_x");
                rest = &rest[2..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn si_text(si: &Elem) -> String {
    let mut out = String::new();
    for c in si.children() {
        match c.name.as_str() {
            "t" => out.push_str(&c.text()),
            "r" => {
                if let Some(t) = c.child("t") {
                    out.push_str(&t.text());
                }
            }
            _ => {}
        }
    }
    unescape_text(&out)
}

struct SheetRef {
    name: String,
    hidden: bool,
    part: String,
}

fn list_sheets(archive: &mut Archive) -> (Vec<SheetRef>, bool) {
    let mut sheets = Vec::new();
    let mut date1904 = false;
    if let Some(wb) = read_xml(archive, "xl/workbook.xml") {
        date1904 = wb
            .child("workbookPr")
            .and_then(|p| p.attr("date1904"))
            .is_some_and(|v| v == "1" || v == "true");
        let rels = read_rels(archive, "xl/workbook.xml");
        if let Some(list) = wb.child("sheets") {
            for s in list.children().filter(|c| c.name == "sheet") {
                let Some(rel) = s.attr("r:id").and_then(|id| rels.get(id)) else {
                    continue;
                };
                sheets.push(SheetRef {
                    name: s.attr("name").unwrap_or("Sheet").to_string(),
                    hidden: matches!(s.attr("state"), Some("hidden" | "veryHidden")),
                    part: resolve_part("xl/workbook.xml", &rel.target),
                });
            }
        }
    }
    if sheets.is_empty() {
        let mut names: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                archive
                    .by_index(i)
                    .ok()
                    .and_then(|f| f.name().ok().map(|n| n.into_owned()))
            })
            .filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml"))
            .collect();
        names.sort();
        for part in names {
            let name = part
                .trim_start_matches("xl/worksheets/")
                .trim_end_matches(".xml")
                .to_string();
            sheets.push(SheetRef {
                name,
                hidden: false,
                part,
            });
        }
    }
    (sheets, date1904)
}

fn read_sheet_rows(
    xml: &str,
    shared: &[String],
    kinds: &[CellKind],
    date1904: bool,
    budget: &mut usize,
) -> Result<Vec<Vec<String>>, String> {
    let mut reader = Reader::from_str(xml);
    let mut rows: Vec<(usize, Vec<String>)> = Vec::new();
    let mut merges: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut row_num = 0usize;
    let mut row: Vec<String> = Vec::new();
    let mut in_row = false;
    // Current cell: (column, type, style index, collected text)
    let mut cell: Option<(usize, String, usize, String)> = None;
    let mut capture = false;
    let mut in_is = false;
    let mut in_phonetic = false;
    let mut next_col = 0usize;

    let finish_cell = |cell: (usize, String, usize, String)| -> String {
        let (_, t, style, text) = cell;
        match t.as_str() {
            "s" => text
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| shared.get(i).cloned())
                .unwrap_or_default(),
            "inlineStr" | "str" => unescape_text(&text),
            "e" | "d" => text,
            "b" => if text.trim() == "1" { "TRUE" } else { "FALSE" }.to_string(),
            _ => {
                let raw = text.trim();
                match raw.parse::<f64>() {
                    Ok(x) => match kinds.get(style).copied().unwrap_or(CellKind::General) {
                        CellKind::General => trim_float(x),
                        CellKind::Percent => format!("{}%", trim_float((x * 1e6).round() / 1e4)),
                        k => format_serial(x, k, date1904),
                    },
                    Err(_) => raw.to_string(),
                }
            }
        }
    };

    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("Invalid XML: {e}"))?;
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let name = local(e.name().as_ref());
                match name.as_str() {
                    "row" => {
                        in_row = true;
                        row = Vec::new();
                        next_col = 0;
                        row_num = e
                            .attributes()
                            .flatten()
                            .find(|a| local(a.key.as_ref()) == "r")
                            .and_then(|a| {
                                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .ok()
                                    .and_then(|v| v.parse::<usize>().ok())
                            })
                            .map_or(row_num + 1, |n| n.saturating_sub(1).max(row_num));
                    }
                    "mergeCell" if merges.len() < 20_000 => {
                        let range = e
                            .attributes()
                            .flatten()
                            .find(|a| local(a.key.as_ref()) == "ref")
                            .and_then(|a| {
                                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .ok()
                                    .map(|v| v.into_owned())
                            });
                        if let Some(m) = range.as_deref().and_then(parse_range) {
                            merges.push(m);
                        }
                    }
                    "c" if in_row => {
                        let mut col = next_col;
                        let mut t = String::new();
                        let mut style = 0usize;
                        for a in e.attributes().flatten() {
                            let v = a
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .map(|v| v.into_owned())
                                .unwrap_or_default();
                            match local(a.key.as_ref()).as_str() {
                                "r" => {
                                    if let Some(i) = column_index(&v) {
                                        col = i;
                                    }
                                }
                                "t" => t = v,
                                "s" => style = v.parse().unwrap_or(0),
                                _ => {}
                            }
                        }
                        next_col = col + 1;
                        cell = Some((col, t, style, String::new()));
                    }
                    "v" if cell.is_some() => capture = true,
                    "is" if cell.is_some() => in_is = true,
                    "rPh" => in_phonetic = true,
                    "t" if in_is && !in_phonetic => capture = true,
                    _ => {}
                }
            }
            Event::End(e) => {
                let name = local(e.name().as_ref());
                match name.as_str() {
                    "v" | "t" => capture = false,
                    "is" => in_is = false,
                    "rPh" => in_phonetic = false,
                    "c" => {
                        if let Some(c) = cell.take() {
                            let col = c.0;
                            let value = finish_cell(c);
                            if !value.is_empty() {
                                if col > 16_384 {
                                    continue;
                                }
                                *budget = budget.saturating_add(value.len() + 3);
                                if *budget > MAX_OUTPUT_BYTES {
                                    return Err("Spreadsheet output exceeds limit".into());
                                }
                                if row.len() <= col {
                                    row.resize(col + 1, String::new());
                                }
                                row[col] = value;
                            }
                        }
                    }
                    "row" => {
                        in_row = false;
                        if row.iter().any(|c| !c.trim().is_empty()) {
                            rows.push((row_num, std::mem::take(&mut row)));
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(t) if capture => {
                if let Some(c) = cell.as_mut() {
                    c.3.push_str(&t);
                }
            }
            Event::GeneralRef(r) if capture => {
                if let Some(c) = cell.as_mut() {
                    if r.is_char_ref() {
                        if let Ok(Some(ch)) = r.resolve_char_ref() {
                            c.3.push(ch);
                        }
                    } else {
                        match &*r {
                            "amp" => c.3.push('&'),
                            "lt" => c.3.push('<'),
                            "gt" => c.3.push('>'),
                            "quot" => c.3.push('"'),
                            "apos" => c.3.push('\''),
                            _ => {}
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    apply_merges(&mut rows, &merges);
    Ok(rows.into_iter().map(|(_, r)| r).collect())
}

/// `A1:C3` -> (first row, first col, last row, last col), zero-based.
fn parse_range(range: &str) -> Option<(usize, usize, usize, usize)> {
    let (a, b) = range.split_once(':')?;
    let split = |r: &str| -> Option<(usize, usize)> {
        let col = column_index(r)?;
        let row: usize = r
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .ok()?;
        Some((row.checked_sub(1)?, col))
    };
    let (r1, c1) = split(a)?;
    let (r2, c2) = split(b)?;
    Some((r1, c1, r2.max(r1), c2.max(c1)))
}

/// Repeats a merged cell's value over the rows and columns it spans, so every row of a table
/// still carries its label and every column its header.
fn apply_merges(rows: &mut [(usize, Vec<String>)], merges: &[(usize, usize, usize, usize)]) {
    for &(r1, c1, r2, c2) in merges {
        let value = rows
            .iter()
            .find(|(n, _)| *n == r1)
            .and_then(|(_, cells)| cells.get(c1))
            .filter(|v| !v.trim().is_empty())
            .cloned();
        let Some(value) = value else { continue };
        for (n, cells) in rows.iter_mut() {
            if *n < r1 || *n > r2 {
                continue;
            }
            for col in c1..=c2.min(c1 + 63) {
                if cells.len() <= col {
                    cells.resize(col + 1, String::new());
                }
                if cells[col].trim().is_empty() {
                    cells[col] = value.clone();
                }
            }
        }
    }
}

/// Charts drawn on a sheet, as data tables.
fn sheet_charts(archive: &mut Archive, sheet_part: &str) -> Vec<String> {
    let mut out = Vec::new();
    for drawing in read_rels(archive, sheet_part)
        .values()
        .filter(|r| r.kind.ends_with("/drawing"))
    {
        let drawing_part = resolve_part(sheet_part, &drawing.target);
        let mut chart_parts: Vec<String> = read_rels(archive, &drawing_part)
            .values()
            .filter(|r| r.kind.ends_with("/chart"))
            .map(|r| resolve_part(&drawing_part, &r.target))
            .collect();
        chart_parts.sort();
        for part in chart_parts {
            if let Some(root) = read_xml(archive, &part) {
                let md = chart_to_markdown(&root);
                if !md.is_empty() {
                    out.push(md);
                }
            }
        }
    }
    out
}

pub(crate) fn xlsx_to_markdown(path: &Path) -> Result<String, String> {
    let mut archive = open_archive(path, "XLSX")?;
    let (sheets, date1904) = list_sheets(&mut archive);
    if sheets.is_empty() {
        return Err("No xl/worksheets/sheet*.xml sheets found in the XLSX.".to_string());
    }
    let shared: Vec<String> = read_xml(&mut archive, "xl/sharedStrings.xml")
        .map(|root| {
            root.children()
                .filter(|c| c.name == "si")
                .map(si_text)
                .collect()
        })
        .unwrap_or_default();
    let kinds = read_xml(&mut archive, "xl/styles.xml")
        .map(|s| parse_cell_kinds(&s))
        .unwrap_or_default();

    let mut out = String::new();
    let mut budget = 0usize;
    for sheet in sheets {
        let Some(xml) = read_entry(&mut archive, &sheet.part) else {
            continue;
        };
        let rows = read_sheet_rows(&xml, &shared, &kinds, date1904, &mut budget)?;
        drop(xml);
        out.push_str(&format!(
            "## {}{}\n\n",
            sheet.name,
            if sheet.hidden { " (hidden)" } else { "" }
        ));
        let charts = sheet_charts(&mut archive, &sheet.part);
        if rows.is_empty() {
            if charts.is_empty() {
                out.push_str("(empty)\n\n");
            } else {
                out.push_str(&charts.join("\n\n"));
                out.push_str("\n\n");
            }
            continue;
        }
        out.push_str(&md_table(without_empty_columns(rows)));
        out.push_str("\n\n");
        for chart in charts {
            out.push_str(&chart);
            out.push_str("\n\n");
        }
        if out.len() > MAX_OUTPUT_BYTES {
            return Err("Spreadsheet output exceeds limit".into());
        }
    }
    Ok(out.trim().to_string())
}

/// Drops the columns that are empty in every row.
pub(super) fn without_empty_columns(rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let keep: Vec<usize> = (0..width)
        .filter(|&c| {
            rows.iter()
                .any(|r| r.get(c).is_some_and(|v| !v.trim().is_empty()))
        })
        .collect();
    rows.into_iter()
        .map(|r| {
            keep.iter()
                .map(|&c| r.get(c).cloned().unwrap_or_default())
                .collect()
        })
        .collect()
}
