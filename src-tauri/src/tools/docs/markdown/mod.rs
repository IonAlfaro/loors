//! Structured Markdown extraction for Office / OpenDocument / EPUB containers.
//!
//! Instead of stripping tags with regexes, each format is parsed with a real XML parser and
//! mapped to Markdown the way a model reads best: headings, lists, bold/italic, links, GFM
//! tables, footnotes, slide notes, chart data and typed spreadsheet cells (dates, percentages).
//! DTDs are never expanded, nesting depth and node counts are bounded.

use super::limits::{checked_archive, read_bounded_limit, MAX_ENTRY_TEXT_BYTES};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use zip::ZipArchive;

const MAX_XML_DEPTH: usize = 200;
const MAX_XML_NODES: usize = 3_000_000;
const MAX_OUTPUT_BYTES: usize = MAX_ENTRY_TEXT_BYTES as usize;
/// Placeholder for a hard line break inside inline text; rendered per context.
const BREAK: char = '\u{2028}';

type Archive = ZipArchive<File>;

// ---------------------------------------------------------------------------------------------
// Minimal XML tree
// ---------------------------------------------------------------------------------------------

pub(super) enum Node {
    Elem(Elem),
    Text(String),
}

/// An element with its prefix stripped (`w:p` -> `p`), attributes keyed by local name.
pub(super) struct Elem {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Node>,
}

impl Elem {
    fn new(name: String) -> Self {
        Elem {
            name,
            attrs: Vec::new(),
            kids: Vec::new(),
        }
    }

    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn children(&self) -> impl Iterator<Item = &Elem> {
        self.kids.iter().filter_map(|n| match n {
            Node::Elem(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn child(&self, name: &str) -> Option<&Elem> {
        self.children().find(|e| e.name == name)
    }

    /// All text below this element, concatenated in document order.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for node in &self.kids {
            match node {
                Node::Text(t) => out.push_str(t),
                Node::Elem(e) => e.collect_text(out),
            }
        }
    }

    /// Every descendant (not including `self`) with this name, in document order.
    pub fn descendants<'a>(&'a self, name: &str, out: &mut Vec<&'a Elem>) {
        for e in self.children() {
            if e.name == name {
                out.push(e);
            }
            e.descendants(name, out);
        }
    }

    fn find_descendant(&self, name: &str) -> Option<&Elem> {
        for e in self.children() {
            if e.name == name {
                return Some(e);
            }
            if let Some(found) = e.find_descendant(name) {
                return Some(found);
            }
        }
        None
    }
}

fn local(name: &str) -> String {
    match name.rfind(':') {
        Some(i) => name[i + 1..].to_string(),
        None => name.to_string(),
    }
}

fn start_elem(e: &BytesStart<'_>) -> Elem {
    let mut el = Elem::new(local(e.name().as_ref()));
    for attr in e.attributes().flatten() {
        let raw = attr.key.as_ref();
        // Relationship ids (`r:id`) must not collide with plain `id` attributes.
        let key = match raw.strip_prefix("r:") {
            Some(rest) => format!("r:{rest}"),
            None => local(raw),
        };
        if let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
            el.attrs.push((key, value.into_owned()));
        }
    }
    el
}

fn push_text(stack: &mut [Elem], text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(top) = stack.last_mut() {
        match top.kids.last_mut() {
            Some(Node::Text(prev)) => prev.push_str(text),
            _ => top.kids.push(Node::Text(text.to_string())),
        }
    }
}

pub(super) fn parse_xml(xml: &str) -> Result<Elem, String> {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<Elem> = vec![Elem::new("#root".into())];
    let mut nodes = 0usize;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("Invalid XML: {e}"))?;
        match event {
            Event::Start(e) => {
                nodes += 1;
                if stack.len() > MAX_XML_DEPTH {
                    return Err("XML nesting is too deep".into());
                }
                stack.push(start_elem(&e));
            }
            Event::Empty(e) => {
                nodes += 1;
                let el = start_elem(&e);
                if let Some(top) = stack.last_mut() {
                    top.kids.push(Node::Elem(el));
                }
            }
            Event::End(_) => {
                if stack.len() > 1 {
                    if let Some(el) = stack.pop() {
                        if let Some(top) = stack.last_mut() {
                            top.kids.push(Node::Elem(el));
                        }
                    }
                }
            }
            Event::Text(t) => push_text(&mut stack, &t),
            Event::CData(c) => push_text(&mut stack, &c),
            Event::GeneralRef(r) => {
                if r.is_char_ref() {
                    if let Ok(Some(ch)) = r.resolve_char_ref() {
                        push_text(&mut stack, &ch.to_string());
                    }
                } else {
                    let replacement = match &*r {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    };
                    push_text(&mut stack, replacement);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if nodes > MAX_XML_NODES {
            return Err("XML has too many elements".into());
        }
    }
    while stack.len() > 1 {
        if let Some(el) = stack.pop() {
            if let Some(top) = stack.last_mut() {
                top.kids.push(Node::Elem(el));
            }
        }
    }
    let root = stack.pop().ok_or("Empty XML")?;
    root.kids
        .into_iter()
        .find_map(|n| match n {
            Node::Elem(e) => Some(e),
            Node::Text(_) => None,
        })
        .ok_or_else(|| "XML has no root element".to_string())
}

// ---------------------------------------------------------------------------------------------
// Archive helpers
// ---------------------------------------------------------------------------------------------

fn read_entry(archive: &mut Archive, name: &str) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut out = String::new();
    read_bounded_limit(&mut entry, &mut out, MAX_ENTRY_TEXT_BYTES).ok()?;
    Some(out)
}

fn read_xml(archive: &mut Archive, name: &str) -> Option<Elem> {
    parse_xml(&read_entry(archive, name)?).ok()
}

fn open_archive(path: &Path, label: &str) -> Result<Archive, String> {
    let file = File::open(path).map_err(|e| format!("Could not open {label}: {e}"))?;
    checked_archive(file)
}

fn dir_of(part: &str) -> &str {
    part.rfind('/').map_or("", |i| &part[..=i])
}

/// Resolves `target` relative to the directory of `base_part`, normalizing `..` and `.`.
fn resolve_part(base_part: &str, target: &str) -> String {
    let target = target.split('#').next().unwrap_or(target);
    let joined = match target.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("{}{}", dir_of(base_part), target),
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

struct Rel {
    target: String,
    external: bool,
    kind: String,
}

fn read_rels(archive: &mut Archive, part: &str) -> HashMap<String, Rel> {
    let rels_path = format!("{}_rels/{}.rels", dir_of(part), &part[dir_of(part).len()..]);
    let mut map = HashMap::new();
    if let Some(root) = read_xml(archive, &rels_path) {
        for r in root.children() {
            if let (Some(id), Some(target)) = (r.attr("Id"), r.attr("Target")) {
                map.insert(
                    id.to_string(),
                    Rel {
                        target: target.to_string(),
                        external: r.attr("TargetMode") == Some("External"),
                        kind: r.attr("Type").unwrap_or("").to_string(),
                    },
                );
            }
        }
    }
    map
}

// ---------------------------------------------------------------------------------------------
// Inline formatting and shared Markdown helpers
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default, PartialEq)]
struct Fmt {
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<String>,
}

struct Seg {
    text: String,
    fmt: Fmt,
}

fn plain_seg(text: impl Into<String>) -> Seg {
    Seg {
        text: text.into(),
        fmt: Fmt::default(),
    }
}

fn safe_link(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if let Some(colon) = url.find(':') {
        let scheme = url[..colon].to_ascii_lowercase();
        let looks_like_scheme = scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
        if looks_like_scheme
            && !matches!(
                scheme.as_str(),
                "http" | "https" | "mailto" | "file" | "ftp" | "tel"
            )
        {
            return None;
        }
    }
    Some(
        url.replace(' ', "%20")
            .replace('(', "%28")
            .replace(')', "%29"),
    )
}

fn wrap_fmt(text: &str, fmt: &Fmt, plain: bool) -> String {
    let core = text.trim();
    if core.is_empty() {
        return text.to_string();
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let trail = &text[text.trim_end().len()..];
    let mut s = core.to_string();
    if !plain {
        if fmt.strike {
            s = format!("~~{s}~~");
        }
        if fmt.bold {
            s = format!("**{s}**");
        }
        if fmt.italic {
            s = format!("*{s}*");
        }
    }
    if let Some(url) = &fmt.link {
        s = format!("[{s}]({url})");
    }
    format!("{lead}{s}{trail}")
}

/// Merges adjacent runs with identical formatting, then wraps each merged run once.
fn render_segs(segs: &[Seg], plain: bool) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < segs.len() {
        let mut j = i;
        let mut buf = String::new();
        while j < segs.len() && segs[j].fmt == segs[i].fmt {
            buf.push_str(&segs[j].text);
            j += 1;
        }
        out.push_str(&wrap_fmt(&buf, &segs[i].fmt, plain));
        i = j;
    }
    out
}

/// Normalizes a rendered paragraph: no-break spaces, hard breaks, trimmed edges.
fn finish_inline(text: &str, break_as: &str) -> String {
    text.replace('\u{a0}', " ")
        .replace(BREAK, break_as)
        .trim()
        .trim_end_matches(break_as.trim())
        .trim()
        .to_string()
}

fn escape_cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string()
}

pub(in crate::tools::docs) fn md_table(mut rows: Vec<Vec<String>>) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    for row in &mut rows {
        row.resize(width, String::new());
    }
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push_str("| ");
        out.push_str(
            &row.iter()
                .map(|c| escape_cell(c))
                .collect::<Vec<_>>()
                .join(" | "),
        );
        out.push_str(" |\n");
        if i == 0 {
            out.push('|');
            out.push_str(&" --- |".repeat(width));
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

enum Block {
    Text(String),
    Item(String),
}

fn join_blocks(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut prev_item = false;
    for (i, block) in blocks.iter().enumerate() {
        let (text, is_item) = match block {
            Block::Text(t) => (t, false),
            Block::Item(t) => (t, true),
        };
        if i > 0 {
            out.push_str(if is_item && prev_item { "\n" } else { "\n\n" });
        }
        out.push_str(text);
        prev_item = is_item;
    }
    out
}

fn cap_output(mut text: String) -> String {
    if text.len() > MAX_OUTPUT_BYTES {
        let mut cut = MAX_OUTPUT_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n\n[... truncated: output limit reached]");
    }
    text
}

fn is_on(el: &Elem) -> bool {
    !matches!(el.attr("val"), Some("0" | "false" | "off" | "none"))
}
/// A chart (PPTX or XLSX) as a title plus a category/series data table.
fn chart_to_markdown(root: &Elem) -> String {
    let mut out = String::from("**Chart**");
    let mut title_parts = Vec::new();
    if let Some(chart) = root.child("chart") {
        if let Some(title) = chart.child("title") {
            let mut ts = Vec::new();
            title.descendants("t", &mut ts);
            for t in ts {
                title_parts.push(t.text());
            }
        }
    }
    let title = title_parts.join("").trim().to_string();
    if !title.is_empty() {
        out = format!("**Chart: {title}**");
    }
    let mut series = Vec::new();
    root.descendants("ser", &mut series);
    if series.is_empty() {
        return String::new();
    }
    let points = |el: Option<&Elem>| -> Vec<(usize, String)> {
        let mut pts = Vec::new();
        if let Some(el) = el {
            let mut found = Vec::new();
            el.descendants("pt", &mut found);
            for (pos, pt) in found.into_iter().enumerate() {
                let idx = pt.attr("idx").and_then(|i| i.parse().ok()).unwrap_or(pos);
                let value = pt.child("v").map(|v| v.text()).unwrap_or_default();
                pts.push((idx, value));
            }
        }
        pts
    };
    let categories = points(series[0].child("cat").or_else(|| series[0].child("xVal")));
    let mut header = vec!["Category".to_string()];
    let mut columns: Vec<Vec<(usize, String)>> = Vec::new();
    for (i, s) in series.iter().enumerate() {
        let name = s
            .child("tx")
            // The name comes as a reference to a cell (`c:f`) with its value beside it.
            .map(|t| match points(Some(t)).pop() {
                Some((_, name)) => name.trim().to_string(),
                None => t.text().trim().to_string(),
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Series {}", i + 1));
        header.push(name);
        columns.push(points(s.child("val").or_else(|| s.child("yVal"))));
    }
    let n_rows = columns
        .iter()
        .flat_map(|c| c.iter().map(|(i, _)| *i + 1))
        .chain(categories.iter().map(|(i, _)| *i + 1))
        .max()
        .unwrap_or(0)
        .min(500);
    let mut rows = vec![header];
    for i in 0..n_rows {
        let cat = categories
            .iter()
            .find(|(idx, _)| *idx == i)
            .map(|(_, v)| v.clone())
            // Without categories Office numbers the points.
            .unwrap_or_else(|| match categories.is_empty() {
                true => (i + 1).to_string(),
                false => String::new(),
            });
        let mut row = vec![cat];
        for col in &columns {
            row.push(
                col.iter()
                    .find(|(idx, _)| *idx == i)
                    .map(|(_, v)| {
                        v.parse::<f64>()
                            .map(xlsx::trim_float)
                            .unwrap_or_else(|_| v.clone())
                    })
                    .unwrap_or_default(),
            );
        }
        rows.push(row);
    }
    format!("{out}\n\n{}", md_table(rows))
}

mod docx;
mod epub;
mod legacy;
mod odt;
mod omml;
mod pptx;
mod xlsx;
pub(super) use docx::docx_to_markdown;
pub(super) use epub::epub_to_markdown;
pub(super) use legacy::{doc_to_markdown, ppt_to_markdown, xls_to_markdown};
pub(super) use odt::odt_to_markdown;
pub(super) use pptx::pptx_to_markdown;
pub(super) use xlsx::xlsx_to_markdown;
pub(crate) use xlsx::{is_date_code, unescape_text};
