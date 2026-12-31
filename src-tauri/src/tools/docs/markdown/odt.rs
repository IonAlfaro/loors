//! ODT to Markdown: headings, lists, emphasis, links, tables, notes.

use super::{
    cap_output, finish_inline, join_blocks, md_table, open_archive, parse_xml, plain_seg,
    read_entry, render_segs, safe_link, Block, Elem, Fmt, Node, Seg, BREAK,
};
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
struct OdtStyles {
    text: HashMap<String, (bool, bool, bool)>,
    ordered_lists: HashMap<String, bool>,
}

fn parse_odt_styles(root: &Elem) -> OdtStyles {
    let mut styles = OdtStyles::default();
    for holder in root.children().filter(|c| c.name == "automatic-styles") {
        for st in holder.children() {
            let Some(name) = st.attr("name") else {
                continue;
            };
            match st.name.as_str() {
                "style" => {
                    if let Some(tp) = st.child("text-properties") {
                        let bold = tp.attr("font-weight").is_some_and(|w| {
                            w == "bold" || w.parse::<u32>().is_ok_and(|n| n >= 600)
                        });
                        let italic = matches!(tp.attr("font-style"), Some("italic" | "oblique"));
                        let strike = tp
                            .attr("text-line-through-style")
                            .is_some_and(|s| s != "none");
                        styles.text.insert(name.to_string(), (bold, italic, strike));
                    }
                }
                "list-style" => {
                    let ordered = st
                        .children()
                        .next()
                        .is_some_and(|l| l.name == "list-level-style-number");
                    styles.ordered_lists.insert(name.to_string(), ordered);
                }
                _ => {}
            }
        }
    }
    styles
}

struct Odt<'a> {
    styles: &'a OdtStyles,
    notes: Vec<(String, String)>,
}

impl Odt<'_> {
    fn inline(&mut self, parent: &Elem, fmt: &Fmt, segs: &mut Vec<Seg>) {
        for node in &parent.kids {
            match node {
                Node::Text(t) => segs.push(Seg {
                    text: t.replace(['\n', '\t'], " "),
                    fmt: fmt.clone(),
                }),
                Node::Elem(el) => match el.name.as_str() {
                    "span" => {
                        let mut f = fmt.clone();
                        if let Some(&(b, i, s)) =
                            el.attr("style-name").and_then(|n| self.styles.text.get(n))
                        {
                            f.bold |= b;
                            f.italic |= i;
                            f.strike |= s;
                        }
                        self.inline(el, &f, segs);
                    }
                    "a" => {
                        let mut f = fmt.clone();
                        f.link = el.attr("href").and_then(safe_link).or(f.link);
                        self.inline(el, &f, segs);
                    }
                    "s" => {
                        let n = el
                            .attr("c")
                            .and_then(|c| c.parse::<usize>().ok())
                            .unwrap_or(1);
                        segs.push(Seg {
                            text: " ".repeat(n.min(64)),
                            fmt: fmt.clone(),
                        });
                    }
                    "tab" => segs.push(Seg {
                        text: " ".into(),
                        fmt: fmt.clone(),
                    }),
                    "line-break" => segs.push(plain_seg(BREAK.to_string())),
                    "note" => {
                        let label = format!(
                            "{}{}",
                            if el.attr("note-class") == Some("endnote") {
                                "e"
                            } else {
                                ""
                            },
                            self.notes.len() + 1
                        );
                        let body = el
                            .child("note-body")
                            .map(|b| b.text().split_whitespace().collect::<Vec<_>>().join(" "))
                            .unwrap_or_default();
                        self.notes.push((label.clone(), body));
                        segs.push(plain_seg(format!("[^{label}]")));
                    }
                    "frame" => {
                        let alt = el
                            .child("desc")
                            .or_else(|| el.child("title"))
                            .map(|d| d.text())
                            .or_else(|| el.find_descendant("desc").map(|d| d.text()))
                            .unwrap_or_default();
                        let alt = alt.trim();
                        if !alt.is_empty() {
                            segs.push(plain_seg(format!(
                                "![{}](image)",
                                alt.replace(['[', ']'], "")
                            )));
                        }
                    }
                    "annotation" | "tracked-changes" | "bookmark" | "bookmark-start"
                    | "bookmark-end" => {}
                    _ => self.inline(el, fmt, segs),
                },
            }
        }
    }

    fn paragraph_text(&mut self, el: &Elem, plain: bool, break_as: &str) -> String {
        let mut segs = Vec::new();
        self.inline(el, &Fmt::default(), &mut segs);
        finish_inline(&render_segs(&segs, plain), break_as)
    }

    fn blocks(&mut self, parent: &Elem, out: &mut Vec<Block>, list: Option<(bool, usize)>) {
        for el in parent.children() {
            match el.name.as_str() {
                "h" => {
                    let level = el
                        .attr("outline-level")
                        .and_then(|l| l.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 6);
                    let text = self.paragraph_text(el, true, " ");
                    if !text.is_empty() {
                        out.push(Block::Text(format!("{} {text}", "#".repeat(level))));
                    }
                }
                "p" => {
                    let text = self.paragraph_text(el, false, "\n");
                    if text.is_empty() {
                        continue;
                    }
                    match list {
                        Some((ordered, depth)) => {
                            let indent = "  ".repeat(depth);
                            let marker = if ordered { "1." } else { "-" };
                            out.push(Block::Item(format!(
                                "{indent}{marker} {}",
                                text.replace('\n', " ")
                            )));
                        }
                        None => out.push(Block::Text(text)),
                    }
                }
                "list" => {
                    let ordered = el
                        .attr("style-name")
                        .and_then(|n| self.styles.ordered_lists.get(n).copied())
                        .or(list.map(|l| l.0))
                        .unwrap_or(false);
                    let depth = list.map_or(0, |l| l.1 + 1);
                    let mut number = 0usize;
                    for item in el
                        .children()
                        .filter(|c| c.name == "list-item" || c.name == "list-header")
                    {
                        number += 1;
                        let start = out.len();
                        self.blocks(item, out, Some((ordered, depth)));
                        // Real numbers for ordered lists make the sequence explicit.
                        if ordered {
                            if let Some(Block::Item(first)) = out.get_mut(start) {
                                let indent_len = first.len() - first.trim_start().len();
                                if let Some(rest) = first[indent_len..].strip_prefix("1. ") {
                                    *first = format!("{}{number}. {rest}", &first[..indent_len]);
                                }
                            }
                        }
                    }
                }
                "table" => self.table(el, out),
                "section" | "index-body" => self.blocks(el, out, list),
                _ => {}
            }
        }
    }

    /// The text of a cell, line by line, with the lists and tables it may hold.
    fn cell_parts(&mut self, parent: &Elem, mark: &str, parts: &mut Vec<String>) {
        for el in parent.children() {
            match el.name.as_str() {
                "p" | "h" => {
                    let text = self.paragraph_text(el, false, "<br>");
                    if !text.is_empty() {
                        parts.push(format!("{mark}{text}"));
                    }
                }
                "list" => self.cell_parts(el, "\u{2022} ", parts),
                "list-item" | "list-header" | "section" | "table" | "table-header-rows"
                | "table-rows" | "table-row-group" => self.cell_parts(el, mark, parts),
                "table-row" => {
                    let mut cells = Vec::new();
                    for cell in el.children().filter(|c| c.name == "table-cell") {
                        let mut inner = Vec::new();
                        self.cell_parts(cell, "", &mut inner);
                        cells.push(inner.join(" "));
                    }
                    let line = cells.join(" / ");
                    if !line.trim_matches([' ', '/']).is_empty() {
                        parts.push(line);
                    }
                }
                _ => {}
            }
        }
    }

    fn table(&mut self, table: &Elem, out: &mut Vec<Block>) {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut row_elems: Vec<&Elem> = Vec::new();
        for el in table.children() {
            match el.name.as_str() {
                "table-row" => row_elems.push(el),
                "table-header-rows" | "table-rows" | "table-row-group" => {
                    row_elems.extend(el.children().filter(|c| c.name == "table-row"))
                }
                _ => {}
            }
        }
        for tr in row_elems {
            let mut row = Vec::new();
            for tc in tr
                .children()
                .filter(|c| c.name == "table-cell" || c.name == "covered-table-cell")
            {
                let text = if tc.name == "covered-table-cell" {
                    String::new()
                } else {
                    let mut parts = Vec::new();
                    self.cell_parts(tc, "", &mut parts);
                    parts.join("<br>")
                };
                let span = tc
                    .attr("number-columns-spanned")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 64);
                row.push(text);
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

pub(crate) fn odt_to_markdown(path: &Path) -> Result<String, String> {
    let mut archive = open_archive(path, "ODT")?;
    let xml = read_entry(&mut archive, "content.xml")
        .ok_or_else(|| "The ODT does not contain content.xml".to_string())?;
    let root = parse_xml(&xml)?;
    drop(xml);
    let styles = parse_odt_styles(&root);
    let mut odt = Odt {
        styles: &styles,
        notes: Vec::new(),
    };
    let mut blocks = Vec::new();
    if let Some(text) = root.child("body").and_then(|b| b.child("text")) {
        odt.blocks(text, &mut blocks, None);
    }
    let mut out = join_blocks(&blocks);
    if !odt.notes.is_empty() {
        out.push_str("\n\n");
        let defs: Vec<String> = odt
            .notes
            .iter()
            .map(|(label, body)| format!("[^{label}]: {body}"))
            .collect();
        out.push_str(&defs.join("\n"));
    }
    Ok(cap_output(out.trim().to_string()))
}
