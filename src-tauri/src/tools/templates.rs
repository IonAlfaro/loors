//! Fills Word (`.docx`) and Excel (`.xlsx`) templates from JSON.
//!
//! The template is an ordinary document that someone designed in Word or Excel, with
//! `{{name}}` placeholders where values go. Only the text of the document's XML parts is
//! rewritten: styles, headers, formulas, charts, images and every other part are copied
//! byte for byte, so the result looks like the template.
//!
//! Placeholders: `{{name}}`, `{{customer.address.city}}`, `{{lines.0.amount}}`, with optional
//! filters `|upper`, `|lower`, `|number` (two decimals). In Word a table row containing
//! `{{#each lines}}` is repeated once per item of `lines`; inside it `{{item.field}}`,
//! `{{item}}` and `{{index}}` (from 1) refer to the current item. In Excel a cell that is
//! exactly `{{total|number}}` (or whose value is a JSON number) becomes a number, anything
//! else becomes text, and the workbook recalculates when opened.
//!
//! Not supported: images, `{{#if}}`, loops inside nested tables, and row loops in Excel (rows
//! would shift and formulas would no longer point at the right cells).
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;

const MAX_TEMPLATE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_PART_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 2000;
const MAX_LOOP_ITEMS: usize = 5000;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("template regex"))
}

fn placeholder_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\{\{\s*([^{}]*?)\s*\}\}")
}

fn each_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\{\{\s*#each\s+([A-Za-z0-9_.\-]+)\s*\}\}")
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Where a placeholder looks things up: the whole data, and inside a row loop the current item.
#[derive(Clone, Copy)]
struct Scope<'a> {
    data: &'a Value,
    item: Option<(&'a Value, usize)>,
}

fn walk<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(root);
    }
    path.split('.').try_fold(root, |cur, part| match cur {
        Value::Object(map) => map.get(part),
        Value::Array(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

/// The value a placeholder expression names, before any filter.
fn lookup<'a>(scope: Scope<'a>, path: &str) -> Option<std::borrow::Cow<'a, Value>> {
    use std::borrow::Cow;
    match (path, scope.item) {
        ("index", Some((_, n))) => Some(Cow::Owned(Value::from(n + 1))),
        ("index0", Some((_, n))) => Some(Cow::Owned(Value::from(n))),
        ("item", Some((item, _))) => Some(Cow::Borrowed(item)),
        (p, Some((item, _))) if p.starts_with("item.") => walk(item, &p[5..]).map(Cow::Borrowed),
        (p, _) => walk(scope.data, p).map(Cow::Borrowed),
    }
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn apply_filters(value: &Value, filters: &[&str]) -> Value {
    let mut out = value.clone();
    for filter in filters {
        out = match *filter {
            "upper" => Value::String(plain(&out).to_uppercase()),
            "lower" => Value::String(plain(&out).to_lowercase()),
            "number" => match crate::engine::data_rules::parse_number(&out) {
                Some(n) => Value::String(format!("{n:.2}")),
                None => out,
            },
            _ => out,
        };
    }
    out
}

/// What an expression such as `customer.name|upper` evaluates to; `None` when the data has no such value.
fn evaluate(scope: Scope, expr: &str) -> Option<Value> {
    let mut parts = expr.split('|').map(str::trim);
    let path = parts.next().unwrap_or("");
    let filters: Vec<&str> = parts.collect();
    let value = lookup(scope, path)?;
    Some(apply_filters(&value, &filters))
}

/// Replaces every `{{expr}}` in already-XML text. `breaks` turns line breaks into Word line breaks.
fn render(text: &str, scope: Scope, breaks: bool, missing: &mut BTreeSet<String>) -> String {
    placeholder_re()
        .replace_all(text, |caps: &regex::Captures| {
            let expr = xml_unescape(&caps[1]);
            if expr.starts_with('#') || expr.starts_with('/') {
                return caps[0].to_string();
            }
            match evaluate(scope, &expr) {
                Some(value) => {
                    let escaped = xml_escape(&plain(&value));
                    if breaks {
                        escaped
                            .replace("\r\n", "\n")
                            .replace('\n', "</w:t><w:br/><w:t xml:space=\"preserve\">")
                    } else {
                        escaped
                    }
                }
                None => {
                    missing.insert(expr.split('|').next().unwrap_or("").trim().to_string());
                    String::new()
                }
            }
        })
        .into_owned()
}

fn word_text_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s)<w:t(?:\s[^>]*)?>(.*?)</w:t>")
}

fn paragraph_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s)<w:p[ >].*?</w:p>")
}

/// Word often splits `{{name}}` over several runs (`<w:t>{{na</w:t>...<w:t>me}}</w:t>`). Moves each
/// placeholder whole into the first run it touches, leaving that run's formatting in charge.
fn merge_split_placeholders(xml: &str) -> String {
    paragraph_re()
        .replace_all(xml, |caps: &regex::Captures| {
            let paragraph = &caps[0];
            let mut segments: Vec<String> = word_text_re()
                .captures_iter(paragraph)
                .map(|c| c[1].to_string())
                .collect();
            let joined: String = segments.concat();
            if !joined.contains("{{") {
                return paragraph.to_string();
            }
            let mut starts = Vec::with_capacity(segments.len());
            let mut at = 0;
            for s in &segments {
                starts.push(at);
                at += s.len();
            }
            let owner = |pos: usize| starts.iter().rposition(|&s| s <= pos).unwrap_or(0);
            let mut changed = false;
            let matches: Vec<(usize, usize)> = placeholder_re()
                .find_iter(&joined)
                .map(|m| (m.start(), m.end()))
                .collect();
            for (s, e) in matches.into_iter().rev() {
                let (first, last) = (owner(s), owner(e.saturating_sub(1)));
                if first == last {
                    continue;
                }
                changed = true;
                let keep_head = segments[first][..s - starts[first]].to_string();
                let keep_tail = segments[last][e - starts[last]..].to_string();
                segments[first] = format!("{keep_head}{}", &joined[s..e]);
                for segment in &mut segments[first + 1..last] {
                    segment.clear();
                }
                segments[last] = keep_tail;
            }
            if !changed {
                return paragraph.to_string();
            }
            let mut index = 0;
            word_text_re()
                .replace_all(paragraph, |_: &regex::Captures| {
                    let text = &segments[index];
                    index += 1;
                    format!("<w:t xml:space=\"preserve\">{text}</w:t>")
                })
                .into_owned()
        })
        .into_owned()
}

fn row_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s)<w:tr[ >].*?</w:tr>")
}

/// Fills one XML part of a Word document (body, header, footer...).
pub fn fill_word_xml(
    xml: &str,
    data: &Value,
    missing: &mut BTreeSet<String>,
) -> Result<String, String> {
    let merged = merge_split_placeholders(xml);
    let root = Scope { data, item: None };
    let mut failure: Option<String> = None;
    let expanded = row_re().replace_all(&merged, |caps: &regex::Captures| {
        let row = &caps[0];
        let Some(marker) = each_re().captures(row) else {
            return row.to_string();
        };
        let name = marker[1].to_string();
        let template = each_re().replace_all(row, "").into_owned();
        let items = match evaluate(root, &name) {
            Some(Value::Array(items)) => items,
            Some(_) | None => {
                missing.insert(format!("{name} (a list)"));
                Vec::new()
            }
        };
        if items.len() > MAX_LOOP_ITEMS {
            failure = Some(format!("{name} has more than {MAX_LOOP_ITEMS} items"));
            return String::new();
        }
        items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                render(
                    &template,
                    Scope {
                        data,
                        item: Some((item, i)),
                    },
                    true,
                    missing,
                )
            })
            .collect::<String>()
    });
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(render(&expanded, root, true, missing))
}

fn cell_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"(?s)<c\b([^>]*?)(?:/>|>(.*?)</c>)"#)
}

fn attr(attrs: &str, name: &str) -> Option<String> {
    let pattern = format!(r#"(?:^|\s){name}="([^"]*)""#);
    Regex::new(&pattern)
        .ok()?
        .captures(attrs)
        .map(|c| c[1].to_string())
}

fn shared_strings(xml: &str) -> Vec<String> {
    static SI: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    let (si, t) = (
        re(&SI, r"(?s)<si\b[^>]*>(.*?)</si>"),
        re(&T, r"(?s)<t(?:\s[^>]*)?>(.*?)</t>"),
    );
    si.captures_iter(xml)
        .map(|c| {
            t.captures_iter(&c[1])
                .map(|m| m[1].to_string())
                .collect::<String>()
        })
        .collect()
}

/// Fills one worksheet. Cells with formulas are never touched.
pub fn fill_sheet_xml(
    xml: &str,
    shared: &[String],
    data: &Value,
    missing: &mut BTreeSet<String>,
) -> String {
    let root = Scope { data, item: None };
    cell_re()
        .replace_all(xml, |caps: &regex::Captures| {
            let whole = caps[0].to_string();
            let (attrs, inner) = (&caps[1], caps.get(2).map_or("", |m| m.as_str()));
            if inner.contains("<f") {
                return whole;
            }
            let kind = attr(attrs, "t").unwrap_or_default();
            static V: OnceLock<Regex> = OnceLock::new();
            static IS: OnceLock<Regex> = OnceLock::new();
            let text = match kind.as_str() {
                "s" => re(&V, r"<v>\s*(\d+)\s*</v>")
                    .captures(inner)
                    .and_then(|c| c[1].parse::<usize>().ok())
                    .and_then(|i| shared.get(i))
                    .cloned(),
                "inlineStr" => {
                    static T: OnceLock<Regex> = OnceLock::new();
                    re(&IS, r"(?s)<is>(.*?)</is>").captures(inner).map(|c| {
                        re(&T, r"(?s)<t(?:\s[^>]*)?>(.*?)</t>")
                            .captures_iter(&c[1])
                            .map(|m| m[1].to_string())
                            .collect::<String>()
                    })
                }
                _ => None,
            };
            let Some(text) = text.filter(|t| t.contains("{{")) else {
                return whole;
            };
            // The attributes without the cell type; the type is decided again below.
            let kept = Regex::new(r#"\s+t="[^"]*""#)
                .map(|r| r.replace_all(attrs, "").into_owned())
                .unwrap_or_else(|_| attrs.to_string());
            let single = placeholder_re()
                .captures(&text)
                .filter(|c| c[0].len() == text.trim().len());
            if let Some(c) = &single {
                let expr = xml_unescape(&c[1]);
                if let Some(value) = evaluate(root, &expr) {
                    let number = match &value {
                        Value::Number(n) => n.as_f64(),
                        Value::String(_)
                            if expr.split('|').skip(1).any(|f| f.trim() == "number") =>
                        {
                            crate::engine::data_rules::parse_number(&value)
                        }
                        _ => None,
                    };
                    if let Some(n) = number.filter(|n| n.is_finite()) {
                        return format!("<c{kept}><v>{n}</v></c>");
                    }
                }
            }
            let filled = render(&text, root, false, missing);
            format!(r#"<c{kept} t="inlineStr"><is><t xml:space="preserve">{filled}</t></is></c>"#)
        })
        .into_owned()
}

/// Makes Excel recalculate every formula when the file is opened.
pub fn force_recalculation(workbook_xml: &str) -> String {
    static CALC: OnceLock<Regex> = OnceLock::new();
    let calc = re(&CALC, r"<calcPr\b([^>]*?)(/?)>");
    if let Some(found) = calc.captures(workbook_xml) {
        let attrs = Regex::new(r#"\s+fullCalcOnLoad="[^"]*""#)
            .map(|r| r.replace_all(&found[1], "").into_owned())
            .unwrap_or_default();
        return workbook_xml.replacen(
            &found[0],
            &format!(r#"<calcPr{attrs} fullCalcOnLoad="1"{}>"#, &found[2]),
            1,
        );
    }
    // calcPr sits before these elements in the schema, so it goes in front of whichever comes first.
    for next in [
        "<oleSize",
        "<customWorkbookViews",
        "<pivotCaches",
        "<smartTagPr",
        "<smartTagTypes",
        "<webPublishing",
        "<fileRecoveryPr",
        "<webPublishObjects",
        "<extLst",
        "</workbook>",
    ] {
        if let Some(at) = workbook_xml.find(next) {
            return format!(
                r#"{}<calcPr fullCalcOnLoad="1"/>{}"#,
                &workbook_xml[..at],
                &workbook_xml[at..]
            );
        }
    }
    workbook_xml.to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Excel,
}

fn read_entry(entry: &mut impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read the template: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err("A part of the template is too large".into());
    }
    Ok(bytes)
}

fn is_word_part(name: &str) -> bool {
    name == "word/document.xml"
        || name == "word/footnotes.xml"
        || name == "word/endnotes.xml"
        || ((name.starts_with("word/header") || name.starts_with("word/footer"))
            && name.ends_with(".xml"))
}

fn is_sheet(name: &str) -> bool {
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
    .map_err(|e| format!("The template is not a valid document: {e}"))?;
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
    let template_path = super::resolve_safe_path(workspace, template)?;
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
    let target = super::resolve_safe_path(workspace, path)?;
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
    use serde_json::json;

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
