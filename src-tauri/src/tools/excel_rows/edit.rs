//! Adds and updates rows, and writes the sheet again around them.

use super::xml::{cell_ref, column_letters, elements, escape, escape_cell, Element};
use super::{date_key, has_value, normal, plain, read_rows, written_date_key, Cell, Edit, Row};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) fn new_cell(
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
        _ => match super::super::spreadsheet::parse_iso_date(&text).filter(|_| is_date_cell) {
            Some((serial, _)) => number(serial.to_string()),
            None => format!(
                "{open} t=\"inlineStr\"><{prefix}is><{prefix}t xml:space=\"preserve\">{}</{prefix}t></{prefix}is></{prefix}c>",
                escape_cell(&text)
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

pub(super) fn edit_sheet(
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
                    super::super::spreadsheet::parse_iso_date(value.trim())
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

pub(super) fn row_xml(prefix: &str, number: usize, row: &Row) -> String {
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
pub(super) fn grown_range(range: &str, old_last: usize, new_last: usize) -> Option<String> {
    let (from, to) = range.split_once(':')?;
    let (column, row) = cell_ref(to)?;
    (row >= old_last && row < new_last)
        .then(|| format!("{from}:{}{new_last}", column_letters(column)))
}

/// Replaces the `ref` of the given element, if it ends where the data ended.
pub(super) fn grow_ref(
    xml: &str,
    name: &str,
    old_last: usize,
    new_last: usize,
) -> Result<String, String> {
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

pub(super) fn write_sheet(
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
pub(super) fn grow_table(xml: &str, edit: &Edit) -> Result<Option<String>, String> {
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
