//! PPTX to Markdown: slides in presentation order, titles, bullets, tables, charts, notes.

use super::xlsx::trim_float;
use super::*;

fn shape_pos(el: &Elem) -> Option<(i64, i64)> {
    let xfrm = el
        .child("spPr")
        .or_else(|| el.child("grpSpPr"))
        .and_then(|p| p.child("xfrm"))
        .or_else(|| el.child("xfrm"))?;
    let off = xfrm.child("off")?;
    Some((off.attr("y")?.parse().ok()?, off.attr("x")?.parse().ok()?))
}

fn placeholder_type(el: &Elem) -> Option<(String, bool)> {
    let ph = el.child("nvSpPr")?.child("nvPr")?.child("ph")?;
    Some((
        ph.attr("type").unwrap_or("body").to_string(),
        ph.attr("idx").is_some() || ph.attr("type").is_none(),
    ))
}

struct Slide<'a> {
    archive: &'a mut Archive,
    rels: HashMap<String, Rel>,
    part: String,
}

impl Slide<'_> {
    fn paragraph_segs(&self, p: &Elem) -> Vec<Seg> {
        let mut segs = Vec::new();
        for c in p.children() {
            match c.name.as_str() {
                "r" | "fld" => {
                    let mut fmt = Fmt::default();
                    if let Some(rpr) = c.child("rPr") {
                        fmt.bold = rpr.attr("b") == Some("1");
                        fmt.italic = rpr.attr("i") == Some("1");
                        fmt.strike = matches!(rpr.attr("strike"), Some("sngStrike" | "dblStrike"));
                        fmt.link = rpr
                            .child("hlinkClick")
                            .and_then(|h| h.attr("r:id"))
                            .and_then(|id| self.rels.get(id))
                            .filter(|r| r.external)
                            .and_then(|r| safe_link(&r.target));
                    }
                    if c.name == "fld" && c.attr("type").is_some_and(|t| t.starts_with("slidenum"))
                    {
                        continue;
                    }
                    if let Some(t) = c.child("t") {
                        segs.push(Seg {
                            text: t.text(),
                            fmt,
                        });
                    }
                }
                "br" => segs.push(plain_seg(BREAK.to_string())),
                _ => {}
            }
        }
        segs
    }

    fn text_body(&self, body: &Elem, placeholder_body: bool, out: &mut Vec<Block>) {
        for p in body.children().filter(|c| c.name == "p") {
            let text = finish_inline(&render_segs(&self.paragraph_segs(p), false), " ");
            if text.is_empty() {
                continue;
            }
            let ppr = p.child("pPr");
            let lvl = ppr
                .and_then(|x| x.attr("lvl"))
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0)
                .min(8);
            let no_bullet = ppr.is_some_and(|x| x.child("buNone").is_some());
            let numbered = ppr.is_some_and(|x| x.child("buAutoNum").is_some());
            let bullet = ppr.is_some_and(|x| x.child("buChar").is_some());
            if numbered {
                out.push(Block::Item(format!("{}1. {text}", "  ".repeat(lvl))));
            } else if bullet || (placeholder_body && !no_bullet) {
                out.push(Block::Item(format!("{}- {text}", "  ".repeat(lvl))));
            } else {
                out.push(Block::Text(text));
            }
        }
    }

    fn shapes(&mut self, parent: &Elem, out: &mut Vec<Block>, title_seen: &mut bool) {
        let mut children: Vec<&Elem> = parent
            .children()
            .filter(|c| matches!(c.name.as_str(), "sp" | "pic" | "graphicFrame" | "grpSp"))
            .collect();
        if children.iter().all(|c| shape_pos(c).is_some()) {
            children.sort_by_key(|c| shape_pos(c));
        }
        for el in children {
            match el.name.as_str() {
                "grpSp" => self.shapes(el, out, title_seen),
                "sp" => {
                    let ph = placeholder_type(el);
                    if let Some((kind, _)) = &ph {
                        if matches!(kind.as_str(), "ftr" | "sldNum" | "dt" | "hdr") {
                            continue;
                        }
                    }
                    let Some(body) = el.child("txBody") else {
                        continue;
                    };
                    match &ph {
                        Some((kind, _)) if kind == "title" || kind == "ctrTitle" => {
                            let mut parts = Vec::new();
                            for p in body.children().filter(|c| c.name == "p") {
                                let t =
                                    finish_inline(&render_segs(&self.paragraph_segs(p), true), " ");
                                if !t.is_empty() {
                                    parts.push(t);
                                }
                            }
                            if !parts.is_empty() {
                                *title_seen = true;
                                out.push(Block::Text(format!("### {}", parts.join(" "))));
                            }
                        }
                        Some((kind, _)) if kind == "subTitle" => self.text_body(body, false, out),
                        Some(_) => self.text_body(body, true, out),
                        None => self.text_body(body, false, out),
                    }
                }
                "pic" => {
                    let alt = el
                        .child("nvPicPr")
                        .and_then(|n| n.child("cNvPr"))
                        .and_then(|c| c.attr("descr"))
                        .map(str::trim)
                        .filter(|d| !d.is_empty());
                    if let Some(alt) = alt {
                        out.push(Block::Text(format!(
                            "![{}](image)",
                            alt.replace(['[', ']'], "")
                        )));
                    }
                }
                "graphicFrame" => {
                    let Some(data) = el.child("graphic").and_then(|g| g.child("graphicData"))
                    else {
                        continue;
                    };
                    if let Some(tbl) = data.child("tbl") {
                        let rows = self.pptx_table(tbl);
                        let md = md_table(rows);
                        if !md.is_empty() {
                            out.push(Block::Text(md));
                        }
                    } else if let Some(chart) = data.child("chart") {
                        let target = chart
                            .attr("r:id")
                            .and_then(|id| self.rels.get(id))
                            .map(|r| resolve_part(&self.part, &r.target));
                        if let Some(root) = target.and_then(|t| read_xml(self.archive, &t)) {
                            let md = chart_to_markdown(&root);
                            if !md.is_empty() {
                                out.push(Block::Text(md));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn pptx_table(&self, tbl: &Elem) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for tr in tbl.children().filter(|c| c.name == "tr") {
            let mut row = Vec::new();
            for tc in tr.children().filter(|c| c.name == "tc") {
                let mut parts = Vec::new();
                if let Some(body) = tc.child("txBody") {
                    for p in body.children().filter(|c| c.name == "p") {
                        let t = finish_inline(&render_segs(&self.paragraph_segs(p), false), "<br>");
                        if !t.is_empty() {
                            parts.push(t);
                        }
                    }
                }
                row.push(parts.join("<br>"));
                let span = tc
                    .attr("gridSpan")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 64);
                for _ in 1..span {
                    row.push(String::new());
                }
            }
            if row.iter().any(|c| !c.trim().is_empty()) {
                rows.push(row);
            }
        }
        rows
    }
}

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
            .map(|t| t.text().trim().to_string())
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
            .unwrap_or_default();
        let mut row = vec![cat];
        for col in &columns {
            row.push(
                col.iter()
                    .find(|(idx, _)| *idx == i)
                    .map(|(_, v)| {
                        v.parse::<f64>()
                            .map(trim_float)
                            .unwrap_or_else(|_| v.clone())
                    })
                    .unwrap_or_default(),
            );
        }
        rows.push(row);
    }
    format!("{out}\n\n{}", md_table(rows))
}

fn slide_order(archive: &mut Archive) -> Vec<String> {
    let mut ordered = Vec::new();
    if let Some(pres) = read_xml(archive, "ppt/presentation.xml") {
        let rels = read_rels(archive, "ppt/presentation.xml");
        if let Some(list) = pres.child("sldIdLst") {
            for id in list.children().filter(|c| c.name == "sldId") {
                if let Some(rel) = id.attr("r:id").and_then(|r| rels.get(r)) {
                    ordered.push(resolve_part("ppt/presentation.xml", &rel.target));
                }
            }
        }
    }
    if ordered.is_empty() {
        ordered = (0..archive.len())
            .filter_map(|i| {
                archive
                    .by_index(i)
                    .ok()
                    .and_then(|f| f.name().ok().map(|n| n.into_owned()))
            })
            .filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
            .collect();
        ordered.sort_by_key(|n| {
            n.trim_start_matches("ppt/slides/slide")
                .trim_end_matches(".xml")
                .parse::<usize>()
                .unwrap_or(usize::MAX)
        });
    }
    ordered
}

fn slide_notes(archive: &mut Archive, rels: &HashMap<String, Rel>, slide_part: &str) -> String {
    let Some(rel) = rels.values().find(|r| r.kind.ends_with("/notesSlide")) else {
        return String::new();
    };
    let part = resolve_part(slide_part, &rel.target);
    let Some(root) = read_xml(archive, &part) else {
        return String::new();
    };
    let mut sps = Vec::new();
    root.descendants("sp", &mut sps);
    let mut lines = Vec::new();
    for sp in sps {
        let is_body = sp
            .child("nvSpPr")
            .and_then(|n| n.child("nvPr"))
            .and_then(|n| n.child("ph"))
            .is_some_and(|ph| ph.attr("type") == Some("body"));
        if !is_body {
            continue;
        }
        if let Some(body) = sp.child("txBody") {
            for p in body.children().filter(|c| c.name == "p") {
                let mut texts = Vec::new();
                p.descendants("t", &mut texts);
                let line: String = texts.iter().map(|t| t.text()).collect();
                if !line.trim().is_empty() {
                    lines.push(line.trim().to_string());
                }
            }
        }
    }
    lines.join("\n")
}

pub(crate) fn pptx_to_markdown(path: &Path) -> Result<String, String> {
    let mut archive = open_archive(path, "PPTX")?;
    let slides = slide_order(&mut archive);
    let mut out = String::new();
    for (idx, part) in slides.iter().enumerate() {
        let Some(root) = read_xml(&mut archive, part) else {
            continue;
        };
        let rels = read_rels(&mut archive, part);
        let notes = slide_notes(&mut archive, &rels, part);
        let hidden = root.attr("show") == Some("0");
        let mut blocks = Vec::new();
        let mut title_seen = false;
        if let Some(tree) = root.child("cSld").and_then(|c| c.child("spTree")) {
            let mut slide = Slide {
                archive: &mut archive,
                rels,
                part: part.clone(),
            };
            slide.shapes(tree, &mut blocks, &mut title_seen);
        }
        out.push_str(&format!(
            "## Slide {}{}\n\n",
            idx + 1,
            if hidden { " (hidden)" } else { "" }
        ));
        let body = join_blocks(&blocks);
        if !body.is_empty() {
            out.push_str(&body);
            out.push_str("\n\n");
        }
        if !notes.is_empty() {
            out.push_str("### Notes\n\n");
            out.push_str(&notes);
            out.push_str("\n\n");
        }
        if out.len() > MAX_OUTPUT_BYTES {
            out = cap_output(out);
            break;
        }
    }
    Ok(out.trim().to_string())
}
