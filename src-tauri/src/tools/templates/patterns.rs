//! The placeholders and loops of a template, inside the XML of the document.

use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::OnceLock;

pub(super) const MAX_TEMPLATE_BYTES: u64 = 20 * 1024 * 1024;
pub(super) const MAX_PART_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const MAX_ENTRIES: usize = 2000;
pub(super) const MAX_LOOP_ITEMS: usize = 5000;

pub(super) fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("template regex"))
}

pub(super) fn placeholder_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\{\{\s*([^{}]*?)\s*\}\}")
}

pub(super) fn each_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\{\{\s*#each\s+([A-Za-z0-9_.\-]+)\s*\}\}")
}

pub(super) fn xml_escape(text: &str) -> String {
    // One character XML does not allow, such as those in text taken from a PDF, and Office calls
    // the whole document damaged.
    let allowed = |c: &char| {
        matches!(c, '\t' | '\n' | '\r') || (*c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}'))
    };
    text.chars()
        .filter(allowed)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(super) fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Where a placeholder looks things up: the whole data, and inside a row loop the current item.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub(super) data: &'a Value,
    pub(super) item: Option<(&'a Value, usize)>,
}

pub(super) fn walk<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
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
pub(super) fn lookup<'a>(scope: Scope<'a>, path: &str) -> Option<std::borrow::Cow<'a, Value>> {
    use std::borrow::Cow;
    match (path, scope.item) {
        ("index", Some((_, n))) => Some(Cow::Owned(Value::from(n + 1))),
        ("index0", Some((_, n))) => Some(Cow::Owned(Value::from(n))),
        ("item", Some((item, _))) => Some(Cow::Borrowed(item)),
        (p, Some((item, _))) if p.starts_with("item.") => walk(item, &p[5..]).map(Cow::Borrowed),
        (p, _) => walk(scope.data, p).map(Cow::Borrowed),
    }
}

pub(super) fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(super) fn apply_filters(value: &Value, filters: &[&str]) -> Value {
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
pub(super) fn evaluate(scope: Scope, expr: &str) -> Option<Value> {
    let mut parts = expr.split('|').map(str::trim);
    let path = parts.next().unwrap_or("");
    let filters: Vec<&str> = parts.collect();
    let value = lookup(scope, path)?;
    Some(apply_filters(&value, &filters))
}

/// Replaces every `{{expr}}` in already-XML text. `breaks` turns line breaks into Word line breaks.
pub(super) fn render(
    text: &str,
    scope: Scope,
    breaks: bool,
    missing: &mut BTreeSet<String>,
) -> String {
    placeholder_re()
        .replace_all(text, |caps: &regex::Captures| {
            let expr = xml_unescape(&caps[1]);
            if expr.starts_with('#') || expr.starts_with('/') {
                return caps[0].to_string();
            }
            match evaluate(scope, &expr) {
                Some(value) => {
                    // A value with `{{…}}` in it is text to show, not one more placeholder.
                    let escaped = xml_escape(&plain(&value)).replace("{{", "&#123;&#123;");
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

pub(super) fn word_text_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s)<w:t(?:\s[^>]*)?>(.*?)</w:t>")
}

pub(super) fn paragraph_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s)<w:p[ >].*?</w:p>")
}

/// Word often splits `{{name}}` over several runs (`<w:t>{{na</w:t>...<w:t>me}}</w:t>`). Moves each
/// placeholder whole into the first run it touches, leaving that run's formatting in charge.
pub(super) fn merge_split_placeholders(xml: &str) -> String {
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

pub(super) fn row_re() -> &'static Regex {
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

pub(super) fn cell_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"(?s)<c\b([^>]*?)(?:/>|>(.*?)</c>)"#)
}

pub(super) fn attr(attrs: &str, name: &str) -> Option<String> {
    let pattern = format!(r#"(?:^|\s){name}="([^"]*)""#);
    Regex::new(&pattern)
        .ok()?
        .captures(attrs)
        .map(|c| c[1].to_string())
}

pub(super) fn shared_strings(xml: &str) -> Vec<String> {
    static SI: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    let (si, t) = (
        // An empty `<si/>` counts too: cells name their text by position.
        re(&SI, r"(?s)<si\b[^>]*?(?:/>|>(.*?)</si>)"),
        re(&T, r"(?s)<t(?:\s[^>]*)?>(.*?)</t>"),
    );
    si.captures_iter(xml)
        .map(|c| {
            t.captures_iter(c.get(1).map_or("", |m| m.as_str()))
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
                        // Excel keeps 15 digits: longer identifiers stay text.
                        Value::Number(n)
                            if !n.is_f64() && n.to_string().trim_start_matches('-').len() > 15 =>
                        {
                            None
                        }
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
pub(super) enum Kind {
    Word,
    Excel,
}

pub(super) fn read_entry(entry: &mut impl Read, limit: u64) -> Result<Vec<u8>, String> {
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

pub(super) fn is_word_part(name: &str) -> bool {
    name == "word/document.xml"
        || name == "word/footnotes.xml"
        || name == "word/endnotes.xml"
        || ((name.starts_with("word/header") || name.starts_with("word/footer"))
            && name.ends_with(".xml"))
}
