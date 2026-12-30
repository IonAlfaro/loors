//! Rows of a Google Sheet, through the Sheets API: the sheet is read, the rows to change are
//! worked out like in a local workbook, and only those cells are written back. Google keeps no
//! version to guard against, so two runs on the same sheet at once can overwrite each other.

use super::{column_letters, date_key, normal, plain, written_date_key, MAX_ITEMS};
use crate::tools::drive_files::{check, file_id, unreachable, Drive};
use crate::tools::graph_files::encode;
use crate::tools::spreadsheet::parse_iso_date;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Sheets has a host of its own, apart from the one of Drive.
pub(super) const API: &str = "https://sheets.googleapis.com";

/// What to write, worked out from the cells that are in the sheet.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Plan {
    /// Cells of rows that already exist: (row number from 1, column from 0, value).
    pub(super) cells: Vec<(usize, usize, Value)>,
    /// New rows, as wide as the sheet's columns.
    pub(super) appended: Vec<Vec<Value>>,
    pub(super) updated: usize,
}

/// What a cell holds. A formula is `{"formula": result}` and a date `{"date": day number}`.
fn shown(value: &Value) -> String {
    let inner = value.get("formula").or_else(|| value.get("date"));
    plain(inner.unwrap_or(value))
}

fn is_formula(value: &Value) -> bool {
    value.get("formula").is_some()
}

/// A cell as the API describes it. What was typed tells a formula from text starting with `=`.
fn read_cell(cell: &Value) -> Value {
    let inner = |of: &Value| {
        ["stringValue", "numberValue", "boolValue"]
            .iter()
            .find_map(|k| of.get(*k).cloned())
            .unwrap_or(Value::Null)
    };
    let typed = &cell["userEnteredValue"];
    if typed.get("formulaValue").is_some() {
        json!({ "formula": inner(&cell["effectiveValue"]) })
    } else if let (Some(day), Some("DATE" | "DATE_TIME")) = (
        typed.get("numberValue"),
        cell.pointer("/effectiveFormat/numberFormat/type")
            .and_then(Value::as_str),
    ) {
        json!({ "date": day })
    } else if typed.is_object() {
        inner(typed)
    } else {
        inner(&cell["effectiveValue"])
    }
}

/// A value as a new cell takes it; an empty object leaves the cell empty.
fn new_cell(value: &Value) -> Value {
    let kind = match value {
        Value::Null => return json!({}),
        Value::Number(_) => "numberValue",
        Value::Bool(_) => "boolValue",
        _ => "stringValue",
    };
    json!({ "userEnteredValue": { kind: value } })
}

/// The value for a cell that exists: a date goes into a date cell as one, or it would become text.
fn rewritten(held: Option<&Value>, value: &Value) -> Value {
    let serial = held
        .filter(|cell| cell.get("date").is_some())
        .and(value.as_str())
        .and_then(|text| parse_iso_date(text.trim()));
    match serial {
        Some((serial, _)) => json!(serial),
        None => written(value),
    }
}

/// The value as the sheet takes it: text stays text, so `=A1` is never turned into a formula.
fn written(value: &Value) -> Value {
    match value {
        Value::Null => Value::String(String::new()),
        Value::String(_) | Value::Number(_) | Value::Bool(_) => value.clone(),
        other => Value::String(other.to_string()),
    }
}

pub(super) fn plan(
    values: &[Vec<Value>],
    key: &str,
    items: &[Map<String, Value>],
) -> Result<Plan, String> {
    let has_value = |row: &Vec<Value>| {
        row.iter()
            .any(|v| is_formula(v) || !plain(v).trim().is_empty())
    };
    let header_at = values
        .iter()
        .position(has_value)
        .ok_or("The sheet is empty: its first row must name the columns")?;
    let mut columns: HashMap<String, Vec<usize>> = HashMap::new();
    let mut names = Vec::new();
    for (column, cell) in values[header_at].iter().enumerate() {
        let name = shown(cell);
        if !name.trim().is_empty() {
            names.push(name.trim().to_string());
            columns
                .entry(name.trim().to_lowercase())
                .or_default()
                .push(column);
        }
    }
    let width = values[header_at].len();
    let column_of = |name: &str| match columns.get(&name.trim().to_lowercase()).map(Vec::as_slice) {
        Some([one]) => Ok(*one),
        Some(_) => Err(format!("Two columns are called '{name}'")),
        None => Err(format!(
            "The sheet has no column '{name}'. It has: {}",
            names.join(", ")
        )),
    };
    let key_column = (!key.trim().is_empty())
        .then(|| column_of(key))
        .transpose()?;

    let last = values
        .iter()
        .rposition(has_value)
        .map_or(header_at, |at| at.max(header_at));
    let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
    if let Some(column) = key_column {
        for (at, row) in values.iter().enumerate().skip(header_at + 1) {
            if let Some(cell) = row.get(column).filter(|c| !shown(c).trim().is_empty()) {
                by_key.entry(normal(&shown(cell))).or_default().push(at);
                // `2026-03-15` in the data, a day number in the sheet.
                let day = match cell.get("date") {
                    Some(serial) => serial.as_f64().map(date_key),
                    None => written_date_key(&shown(cell)),
                };
                if let Some(day) = day {
                    by_key.entry(day).or_default().push(at);
                }
            }
        }
    }

    let mut plan = Plan::default();
    let mut touched = std::collections::BTreeSet::new();
    let mut pending: HashMap<String, usize> = HashMap::new();
    for item in items {
        let fields = item
            .iter()
            .map(|(name, value)| Ok((column_of(name)?, name.as_str(), value)))
            .collect::<Result<Vec<_>, String>>()?;
        let wanted = match key_column {
            Some(column) => Some(
                fields
                    .iter()
                    .find(|(c, ..)| *c == column)
                    .map(|(.., v)| plain(v))
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| written_date_key(&v).unwrap_or_else(|| normal(&v)))
                    .ok_or_else(|| format!("Every row needs a value for the key column '{key}'"))?,
            ),
            None => None,
        };
        let found = wanted.as_ref().and_then(|k| by_key.get(k));
        match found.map(Vec::as_slice) {
            Some([at]) => {
                touched.insert(*at);
                for (column, name, value) in &fields {
                    let held = values[*at].get(*column);
                    if held.is_some_and(is_formula) {
                        return Err(format!(
                            "Cell {}{} holds a formula: take '{name}' out of the data",
                            column_letters(*column),
                            at + 1
                        ));
                    }
                    plan.cells.push((*at + 1, *column, rewritten(held, value)));
                }
            }
            Some(_) => {
                return Err(format!(
                    "Several rows have the same '{key}': it cannot tell which to update"
                ))
            }
            None => {
                // The same new key twice in one run is one row.
                let at = match wanted.as_ref().and_then(|k| pending.get(k)) {
                    Some(at) => *at,
                    None => {
                        plan.appended.push(vec![Value::Null; width]);
                        let at = plan.appended.len() - 1;
                        if let Some(k) = wanted {
                            pending.insert(k, at);
                        }
                        at
                    }
                };
                for (column, _, value) in &fields {
                    if plan.appended[at].len() <= *column {
                        plan.appended[at].resize(*column + 1, Value::Null);
                    }
                    plan.appended[at][*column] = written(value);
                }
            }
        }
    }
    if last + 1 + plan.appended.len() > 10_000_000 {
        return Err("The sheet is full".into());
    }
    plan.updated = touched.len();
    Ok(plan)
}

fn quoted(title: &str) -> String {
    format!("'{}'", title.replace('\'', "''"))
}

async fn json_of(response: reqwest::Response) -> Result<Value, String> {
    check(response)
        .await?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from Google: {e}"))
}

pub(super) async fn write_rows(
    base: &str,
    account: &str,
    link: &str,
    sheet: &str,
    key: &str,
    items: Vec<Map<String, Value>>,
) -> Result<String, String> {
    if items.is_empty() {
        return Ok("No rows to write".into());
    }
    if items.len() > MAX_ITEMS {
        return Err(format!("At most {MAX_ITEMS} rows at once"));
    }
    let id = file_id(link)?;
    let drive = Drive::new(base, account)?;
    let send = |method: Method, url: String, body: Option<Value>| {
        let drive = &drive;
        async move {
            let mut request = drive.request(method, &url).await?;
            if let Some(body) = body {
                request = request.json(&body);
            }
            json_of(request.send().await.map_err(unreachable)?).await
        }
    };

    let book = send(
        Method::GET,
        format!("{base}/v4/spreadsheets/{id}?fields=properties.title,sheets.properties.title,sheets.properties.sheetId"),
        None,
    )
    .await?;
    let titles: Vec<String> = book["sheets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["properties"]["title"].as_str().map(str::to_string))
        .collect();
    let wanted = sheet.trim();
    let title = if wanted.is_empty() {
        titles.first().cloned()
    } else {
        titles
            .iter()
            .find(|t| t.to_lowercase() == wanted.to_lowercase())
            .cloned()
    }
    .ok_or_else(|| {
        format!(
            "The spreadsheet has no sheet '{wanted}'. It has: {}",
            titles.join(", ")
        )
    })?;
    let name = book["properties"]["title"]
        .as_str()
        .unwrap_or("Google Sheet");

    let sheet_id = book["sheets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["properties"]["title"].as_str() == Some(title.as_str()))
        .and_then(|s| s["properties"]["sheetId"].as_i64())
        // Google leaves out the id of the first sheet, which is 0.
        .unwrap_or(0);

    let range = encode(&quoted(&title));
    let read = send(
        Method::GET,
        format!("{base}/v4/spreadsheets/{id}?ranges={range}&fields=sheets.data.rowData.values(userEnteredValue,effectiveValue,effectiveFormat.numberFormat.type)"),
        None,
    )
    .await?;
    let values: Vec<Vec<Value>> = read["sheets"][0]["data"][0]["rowData"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            row["values"]
                .as_array()
                .into_iter()
                .flatten()
                .map(read_cell)
                .collect()
        })
        .collect();
    let plan = plan(&values, key, &items)?;

    if !plan.cells.is_empty() {
        let data: Vec<Value> = plan
            .cells
            .iter()
            .map(|(row, column, value)| {
                json!({
                    "range": format!("{}!{}{row}", quoted(&title), column_letters(*column)),
                    "values": [[value]],
                })
            })
            .collect();
        send(
            Method::POST,
            format!("{base}/v4/spreadsheets/{id}/values:batchUpdate"),
            Some(json!({"valueInputOption": "RAW", "data": data})),
        )
        .await?;
    }
    if !plan.appended.is_empty() {
        // Cell by cell from column A, so a table that starts further right stays aligned.
        let rows: Vec<Value> = plan
            .appended
            .iter()
            .map(|row| json!({"values": row.iter().map(new_cell).collect::<Vec<_>>()}))
            .collect();
        send(
            Method::POST,
            format!("{base}/v4/spreadsheets/{id}:batchUpdate"),
            Some(json!({"requests": [{"appendCells": {
                "sheetId": sheet_id,
                "rows": rows,
                "fields": "userEnteredValue",
            }}]})),
        )
        .await?;
    }
    Ok(format!(
        "Google Sheet updated: {} rows added, {} updated: {name} / {title}",
        plan.appended.len(),
        plan.updated
    ))
}

#[cfg(test)]
mod tests;
