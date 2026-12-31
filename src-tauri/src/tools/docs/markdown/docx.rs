//! DOCX to Markdown: styles, numbering, runs, hyperlinks, tables, footnotes.

use super::omml::omml_to_latex;
use super::{
    cap_output, finish_inline, is_on, join_blocks, md_table, open_archive, parse_xml, plain_seg,
    read_entry, read_rels, read_xml, render_segs, safe_link, Archive, Block, Elem, Fmt, Node, Rel,
    Seg, BREAK,
};
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
struct StyleInfo {
    name: String,
    based_on: Option<String>,
    outline: Option<u32>,
    num: Option<(String, u32)>,
}

#[derive(Default)]
struct Numbering {
    num_to_abstract: HashMap<String, String>,
    ordered: HashMap<(String, u32), bool>,
}

impl Numbering {
    fn parse(root: &Elem) -> Self {
        let mut n = Numbering::default();
        for el in root.children() {
            match el.name.as_str() {
                "abstractNum" => {
                    let Some(id) = el.attr("abstractNumId") else {
                        continue;
                    };
                    for lvl in el.children().filter(|c| c.name == "lvl") {
                        let ilvl = lvl.attr("ilvl").and_then(|v| v.parse().ok()).unwrap_or(0);
                        let fmt = lvl
                            .child("numFmt")
                            .and_then(|f| f.attr("val"))
                            .unwrap_or("bullet");
                        n.ordered
                            .insert((id.to_string(), ilvl), !matches!(fmt, "bullet" | "none"));
                    }
                }
                "num" => {
                    if let (Some(id), Some(abs)) = (
                        el.attr("numId"),
                        el.child("abstractNumId").and_then(|a| a.attr("val")),
                    ) {
                        n.num_to_abstract.insert(id.to_string(), abs.to_string());
                    }
                }
                _ => {}
            }
        }
        n
    }

    fn is_ordered(&self, num_id: &str, ilvl: u32) -> Option<bool> {
        let abs = self.num_to_abstract.get(num_id)?;
        self.ordered.get(&(abs.clone(), ilvl)).copied()
    }
}

/// Per-paragraph inline state: pending note references and the stack of open fields.
#[derive(Default)]
struct Inline {
    refs: Option<Vec<(String, String)>>,
    fields: Vec<Field>,
}

#[derive(Default)]
struct Field {
    code: String,
    in_result: bool,
    url: Option<String>,
}

/// External target of a `HYPERLINK "url"` field code; `\l` (in-document anchors) has none.
pub(super) fn hyperlink_target(code: &str) -> Option<String> {
    let code = code.trim();
    let rest = code.strip_prefix("HYPERLINK")?;
    if rest.split_whitespace().any(|t| t == r"\l") {
        return None;
    }
    let start = rest.find('"')? + 1;
    let end = start + rest[start..].find('"')?;
    safe_link(&rest[start..end])
}

struct Docx {
    styles: HashMap<String, StyleInfo>,
    numbering: Numbering,
    rels: HashMap<String, Rel>,
    footnotes: HashMap<String, Elem>,
    endnotes: HashMap<String, Elem>,
    counters: HashMap<String, Vec<u32>>,
    used_notes: Vec<(String, String)>,
}

/// The rows of a table or the cells of a row, also those inside a content control.
fn wrapped<'a>(parent: &'a Elem, name: &str) -> Vec<&'a Elem> {
    let mut found = Vec::new();
    for el in parent.children() {
        match el.name.as_str() {
            n if n == name => found.push(el),
            "sdt" | "sdtContent" | "customXml" => found.extend(wrapped(el, name)),
            _ => {}
        }
    }
    found
}

fn parse_styles(root: &Elem) -> HashMap<String, StyleInfo> {
    let mut map = HashMap::new();
    for st in root.children().filter(|c| c.name == "style") {
        let Some(id) = st.attr("styleId") else {
            continue;
        };
        let mut info = StyleInfo {
            name: st
                .child("name")
                .and_then(|n| n.attr("val"))
                .unwrap_or("")
                .to_string(),
            based_on: st
                .child("basedOn")
                .and_then(|b| b.attr("val"))
                .map(str::to_string),
            ..StyleInfo::default()
        };
        if let Some(ppr) = st.child("pPr") {
            info.outline = ppr
                .child("outlineLvl")
                .and_then(|o| o.attr("val"))
                .and_then(|v| v.parse().ok());
            info.num = num_pr(ppr);
        }
        map.insert(id.to_string(), info);
    }
    map
}

fn num_pr(ppr: &Elem) -> Option<(String, u32)> {
    let np = ppr.child("numPr")?;
    let num_id = np.child("numId")?.attr("val")?.to_string();
    let ilvl = np
        .child("ilvl")
        .and_then(|l| l.attr("val"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Some((num_id, ilvl))
}

fn heading_from_name(id: &str, name: &str) -> Option<usize> {
    let lname = name.to_lowercase();
    let lid = id.to_lowercase();
    if lname == "title" || lid == "title" {
        return Some(1);
    }
    for hay in [&lname, &lid] {
        for prefix in [
            "heading",
            "título",
            "titulo",
            "ttulo",
            "überschrift",
            "titre",
        ] {
            if let Some(rest) = hay.strip_prefix(prefix) {
                if let Ok(n) = rest.trim().parse::<usize>() {
                    return Some(n.clamp(1, 6));
                }
            }
        }
    }
    None
}

impl Docx {
    /// Heading level and numbering of a paragraph style, following `basedOn` chains.
    fn resolve_style(&self, style_id: Option<&str>) -> (Option<usize>, Option<(String, u32)>) {
        let mut level = None;
        let mut num = None;
        let mut current = style_id.map(str::to_string);
        for _ in 0..12 {
            let Some(id) = current else { break };
            let info = self.styles.get(&id);
            if level.is_none() {
                level = info
                    .and_then(|i| i.outline)
                    .filter(|l| *l < 9)
                    .map(|l| (l as usize + 1).min(6))
                    .or_else(|| heading_from_name(&id, info.map_or("", |i| i.name.as_str())));
            }
            if num.is_none() {
                num = info.and_then(|i| i.num.clone());
            }
            current = info.and_then(|i| i.based_on.clone());
        }
        (level, num)
    }

    fn note_label(&mut self, kind: &str, id: &str) -> Option<String> {
        let source = if kind == "footnoteReference" {
            &self.footnotes
        } else {
            &self.endnotes
        };
        let note = source.get(id)?;
        let mut parts = Vec::new();
        for p in note.children().filter(|c| c.name == "p") {
            let text = finish_inline(&render_segs(&self.inline_plain(p), false), " ");
            if !text.is_empty() {
                parts.push(text);
            }
        }
        let label = if kind == "footnoteReference" {
            id.to_string()
        } else {
            format!("e{id}")
        };
        if !self.used_notes.iter().any(|(l, _)| *l == label) {
            self.used_notes.push((label.clone(), parts.join(" ")));
        }
        Some(label)
    }

    /// Inline content without footnote resolution (used inside notes themselves).
    fn inline_plain(&self, p: &Elem) -> Vec<Seg> {
        let mut segs = Vec::new();
        self.collect_inline(p, None, &mut segs, &mut Inline::default());
        segs
    }

    fn inline(&mut self, p: &Elem) -> Vec<Seg> {
        let mut segs = Vec::new();
        let mut st = Inline {
            refs: Some(Vec::new()),
            fields: Vec::new(),
        };
        self.collect_inline(p, None, &mut segs, &mut st);
        if let Some(refs) = st.refs {
            for (kind, id) in refs {
                if let Some(label) = self.note_label(&kind, &id) {
                    let marker = format!("[^{label}]");
                    for seg in &mut segs {
                        if seg.text == format!("\u{1}{kind}:{id}\u{1}") {
                            seg.text = marker.clone();
                        }
                    }
                } else {
                    for seg in &mut segs {
                        if seg.text == format!("\u{1}{kind}:{id}\u{1}") {
                            seg.text.clear();
                        }
                    }
                }
            }
        }
        segs
    }

    fn collect_inline(
        &self,
        parent: &Elem,
        link: Option<&str>,
        segs: &mut Vec<Seg>,
        st: &mut Inline,
    ) {
        for el in parent.children() {
            match el.name.as_str() {
                "r" => self.run(el, link, segs, st),
                "hyperlink" => {
                    let url = el
                        .attr("r:id")
                        .and_then(|id| self.rels.get(id))
                        .filter(|r| r.external)
                        .and_then(|r| safe_link(&r.target));
                    self.collect_inline(el, url.as_deref().or(link), segs, st);
                }
                "ins" | "smartTag" | "fldSimple" | "customXml" | "moveTo" => {
                    self.collect_inline(el, link, segs, st)
                }
                "sdt" => {
                    if let Some(content) = el.child("sdtContent") {
                        self.collect_inline(content, link, segs, st);
                    }
                }
                "oMath" => segs.push(plain_seg(format!("${}$", omml_to_latex(el)))),
                "oMathPara" => {
                    let mut maths = Vec::new();
                    el.descendants("oMath", &mut maths);
                    for m in maths {
                        segs.push(plain_seg(format!("$${}$$", omml_to_latex(m))));
                    }
                }
                _ => {}
            }
        }
    }

    fn run(&self, r: &Elem, link: Option<&str>, segs: &mut Vec<Seg>, st: &mut Inline) {
        let mut fmt = Fmt {
            link: link.map(str::to_string),
            ..Fmt::default()
        };
        if let Some(rpr) = r.child("rPr") {
            if rpr.child("vanish").is_some_and(is_on) {
                return;
            }
            fmt.bold = rpr.child("b").is_some_and(is_on);
            fmt.italic = rpr.child("i").is_some_and(is_on);
            fmt.strike =
                rpr.child("strike").is_some_and(is_on) || rpr.child("dstrike").is_some_and(is_on);
        }
        self.run_content(r, &fmt, segs, st);
    }

    fn run_content(&self, r: &Elem, fmt: &Fmt, segs: &mut Vec<Seg>, st: &mut Inline) {
        // Text inside a field's instruction part is never shown; a HYPERLINK field links the
        // text of its result part.
        let push = |segs: &mut Vec<Seg>, text: String, fmt: &Fmt, fields: &[Field]| {
            if text.is_empty() || fields.last().is_some_and(|f| !f.in_result) {
                return;
            }
            let mut fmt = fmt.clone();
            if fmt.link.is_none() {
                fmt.link = fields
                    .iter()
                    .rev()
                    .find(|f| f.in_result && f.url.is_some())
                    .and_then(|f| f.url.clone());
            }
            segs.push(Seg { text, fmt });
        };
        for c in r.children() {
            match c.name.as_str() {
                "fldChar" => match c.attr("fldCharType") {
                    Some("begin") => st.fields.push(Field::default()),
                    Some("separate") => {
                        if let Some(f) = st.fields.last_mut() {
                            f.in_result = true;
                            f.url = hyperlink_target(&f.code);
                        }
                    }
                    Some("end") => {
                        st.fields.pop();
                    }
                    _ => {}
                },
                "instrText" => {
                    if let Some(f) = st.fields.last_mut().filter(|f| !f.in_result) {
                        f.code.push_str(&c.text());
                    }
                }
                "t" => push(segs, c.text(), fmt, &st.fields),
                "tab" => push(segs, " ".into(), fmt, &st.fields),
                "br" | "cr" => {
                    if c.attr("type") != Some("page") {
                        push(segs, BREAK.to_string(), fmt, &st.fields);
                    }
                }
                "noBreakHyphen" => push(segs, "-".into(), fmt, &st.fields),
                "footnoteReference" | "endnoteReference" => {
                    if let (Some(id), Some(refs)) = (c.attr("id"), st.refs.as_mut()) {
                        refs.push((c.name.clone(), id.to_string()));
                        segs.push(plain_seg(format!("\u{1}{}:{}\u{1}", c.name, id)));
                    }
                }
                "AlternateContent" => {
                    let chosen = c.child("Choice").or_else(|| c.child("Fallback"));
                    if let Some(chosen) = chosen {
                        self.run_content(chosen, fmt, segs, st);
                    }
                }
                "drawing" | "pict" => {
                    if let Some(alt) = c
                        .find_descendant("docPr")
                        .and_then(|d| d.attr("descr"))
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                    {
                        push(
                            segs,
                            format!("![{}](image)", alt.replace(['[', ']'], "")),
                            &Fmt::default(),
                            &st.fields,
                        );
                    }
                    let mut boxes = Vec::new();
                    c.descendants("txbxContent", &mut boxes);
                    for b in boxes {
                        let mut texts = Vec::new();
                        for p in b.children().filter(|x| x.name == "p") {
                            let t = finish_inline(&render_segs(&self.inline_plain(p), false), " ");
                            if !t.is_empty() {
                                texts.push(t);
                            }
                        }
                        if !texts.is_empty() {
                            push(
                                segs,
                                format!(" {} ", texts.join(" ")),
                                &Fmt::default(),
                                &st.fields,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn blocks(&mut self, parent: &Elem, out: &mut Vec<Block>) {
        for el in parent.children() {
            match el.name.as_str() {
                "p" => self.paragraph(el, out),
                "tbl" => self.table(el, out),
                "sdt" => {
                    if let Some(content) = el.child("sdtContent") {
                        self.blocks(content, out);
                    }
                }
                "customXml" | "ins" | "moveTo" => self.blocks(el, out),
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, p: &Elem, out: &mut Vec<Block>) {
        let ppr = p.child("pPr");
        let style_id = ppr
            .and_then(|x| x.child("pStyle"))
            .and_then(|x| x.attr("val"));
        let (style_level, style_num) = self.resolve_style(style_id);
        let level = ppr
            .and_then(|x| x.child("outlineLvl"))
            .and_then(|o| o.attr("val"))
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|l| *l < 9)
            .map(|l| (l as usize + 1).min(6))
            .or(style_level);
        let segs = self.inline(p);
        let text = finish_inline(&render_segs(&segs, level.is_some()), "\n");
        if text.is_empty() {
            return;
        }
        if let Some(level) = level {
            out.push(Block::Text(format!(
                "{} {}",
                "#".repeat(level),
                text.replace('\n', " ")
            )));
            return;
        }
        let num = ppr.and_then(num_pr).or(style_num);
        if let Some((num_id, ilvl)) = num {
            if num_id != "0" {
                if let Some(ordered) = self.numbering.is_ordered(&num_id, ilvl) {
                    let indent = "  ".repeat(ilvl as usize);
                    let marker = if ordered {
                        let counters = self.counters.entry(num_id).or_default();
                        counters.resize(ilvl as usize + 1, 0);
                        counters[ilvl as usize] += 1;
                        counters.truncate(ilvl as usize + 1);
                        format!("{}.", counters[ilvl as usize])
                    } else {
                        "-".to_string()
                    };
                    out.push(Block::Item(format!(
                        "{indent}{marker} {}",
                        text.replace('\n', " ")
                    )));
                    return;
                }
            }
        }
        out.push(Block::Text(text));
    }

    fn cell_text(&mut self, tc: &Elem) -> String {
        let mut parts = Vec::new();
        self.collect_cell(tc, &mut parts);
        parts.join("<br>")
    }

    fn collect_cell(&mut self, parent: &Elem, parts: &mut Vec<String>) {
        for el in parent.children() {
            match el.name.as_str() {
                "p" => {
                    let segs = self.inline(el);
                    let text = finish_inline(&render_segs(&segs, false), "<br>");
                    if !text.is_empty() {
                        let listed = el.child("pPr").is_some_and(|p| p.child("numPr").is_some());
                        parts.push(if listed { format!("• {text}") } else { text });
                    }
                }
                "tbl" => {
                    for tr in wrapped(el, "tr") {
                        let cells: Vec<String> = wrapped(tr, "tc")
                            .into_iter()
                            .map(|tc| self.cell_text(tc))
                            .collect();
                        let line = cells.join(" / ");
                        if !line.trim().is_empty() {
                            parts.push(line);
                        }
                    }
                }
                "sdt" => {
                    if let Some(content) = el.child("sdtContent") {
                        self.collect_cell(content, parts);
                    }
                }
                _ => {}
            }
        }
    }

    fn table(&mut self, tbl: &Elem, out: &mut Vec<Block>) {
        let trs = wrapped(tbl, "tr");
        // A 1x1 table is layout (callout, boxed text): keep its content as normal blocks.
        if trs.len() == 1 {
            let tcs = wrapped(trs[0], "tc");
            if tcs.len() == 1 {
                self.blocks(tcs[0], out);
                return;
            }
        }
        let mut rows: Vec<Vec<String>> = Vec::new();
        for tr in trs {
            let mut row = Vec::new();
            for tc in wrapped(tr, "tc") {
                let tcpr = tc.child("tcPr");
                let continues_merge = tcpr
                    .and_then(|p| p.child("vMerge"))
                    .is_some_and(|m| m.attr("val") != Some("restart"));
                let span = tcpr
                    .and_then(|p| p.child("gridSpan"))
                    .and_then(|g| g.attr("val"))
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 64);
                row.push(if continues_merge {
                    String::new()
                } else {
                    self.cell_text(tc)
                });
                for _ in 1..span {
                    row.push(String::new());
                }
            }
            if row.iter().any(|c| !c.trim().is_empty()) {
                rows.push(row);
            }
        }
        let table = md_table(rows);
        if !table.is_empty() {
            out.push(Block::Text(table));
        }
    }
}

fn notes_map(archive: &mut Archive, part: &str, tag: &str) -> HashMap<String, Elem> {
    let mut map = HashMap::new();
    if let Some(root) = read_xml(archive, part) {
        for note in root.kids {
            if let Node::Elem(el) = note {
                if el.name == tag && el.attr("type").is_none() {
                    if let Some(id) = el.attr("id").map(str::to_string) {
                        map.insert(id, el);
                    }
                }
            }
        }
    }
    map
}

pub(crate) fn docx_to_markdown(path: &Path) -> Result<String, String> {
    let mut archive = open_archive(path, "DOCX")?;
    let xml = read_entry(&mut archive, "word/document.xml")
        .ok_or_else(|| "The DOCX does not contain word/document.xml".to_string())?;
    let document = parse_xml(&xml)?;
    drop(xml);

    let mut docx = Docx {
        styles: read_xml(&mut archive, "word/styles.xml")
            .map(|r| parse_styles(&r))
            .unwrap_or_default(),
        numbering: read_xml(&mut archive, "word/numbering.xml")
            .map(|r| Numbering::parse(&r))
            .unwrap_or_default(),
        rels: read_rels(&mut archive, "word/document.xml"),
        footnotes: notes_map(&mut archive, "word/footnotes.xml", "footnote"),
        endnotes: notes_map(&mut archive, "word/endnotes.xml", "endnote"),
        counters: HashMap::new(),
        used_notes: Vec::new(),
    };

    let mut blocks = Vec::new();
    if let Some(body) = document.child("body") {
        docx.blocks(body, &mut blocks);
    }
    let mut text = join_blocks(&blocks);
    if !docx.used_notes.is_empty() {
        text.push_str("\n\n");
        let defs: Vec<String> = docx
            .used_notes
            .iter()
            .map(|(label, body)| format!("[^{label}]: {body}"))
            .collect();
        text.push_str(&defs.join("\n"));
    }
    Ok(cap_output(text.trim().to_string()))
}
