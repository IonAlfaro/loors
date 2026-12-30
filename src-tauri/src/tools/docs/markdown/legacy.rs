//! Legacy binary Office files: `.xls` (through calamine) and `.doc` / `.ppt` (read straight from
//! their OLE compound file). Text, tables and slide structure are recovered; formatting that
//! lives in separate property tables (styles, bullets, fonts) is not.

use super::docx::hyperlink_target;
use super::xlsx::{format_serial, trim_float, without_empty_columns, CellKind};
use super::{cap_output, finish_inline, join_blocks, md_table, Block, BREAK, MAX_OUTPUT_BYTES};
use crate::tools::docs::read::MAX_ENTRY_TEXT_BYTES;
use std::fs::File;
use std::io::Read;
use std::path::Path;

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

const CP1252_HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

fn cp1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => CP1252_HIGH[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .collect()
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
}

type Compound = cfb::CompoundFile<File>;

fn open_compound(path: &Path, label: &str) -> Result<Compound, String> {
    cfb::open(path).map_err(|e| format!("Could not open {label}: {e}"))
}

fn read_stream(cf: &mut Compound, name: &str) -> Option<Vec<u8>> {
    let mut stream = cf.open_stream(name).ok()?;
    let mut out = Vec::new();
    stream
        .by_ref()
        .take(MAX_ENTRY_TEXT_BYTES * 2 + 1)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() as u64 <= MAX_ENTRY_TEXT_BYTES * 2).then_some(out)
}

// ---------------------------------------------------------------------------------------------
// XLS
// ---------------------------------------------------------------------------------------------

pub(crate) fn xls_to_markdown(path: &Path) -> Result<String, String> {
    use calamine::{open_workbook, Data, Reader, SheetVisible, Xls};
    let mut wb: Xls<_> = open_workbook(path).map_err(|e| format!("Could not open XLS: {e}"))?;
    let hidden: Vec<String> = wb
        .sheets_metadata()
        .iter()
        .filter(|s| s.visible != SheetVisible::Visible)
        .map(|s| s.name.clone())
        .collect();
    let mut out = String::new();
    for (name, range) in wb.worksheets() {
        out.push_str(&format!(
            "## {name}{}\n\n",
            if hidden.contains(&name) {
                " (hidden)"
            } else {
                ""
            }
        ));
        let rows: Vec<Vec<String>> = range
            .rows()
            .map(|row| {
                row.iter()
                    .map(|cell| match cell {
                        Data::Empty => String::new(),
                        Data::Int(i) => i.to_string(),
                        Data::Float(f) => trim_float(*f),
                        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
                        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
                        Data::Error(e) => e.to_string(),
                        Data::DateTime(dt) => {
                            let serial = dt.as_f64();
                            let kind = if dt.is_duration() {
                                CellKind::Elapsed
                            } else if serial < 1.0 {
                                CellKind::Time
                            } else if serial.fract() == 0.0 {
                                CellKind::Date
                            } else {
                                CellKind::DateTime
                            };
                            format_serial(serial, kind, false)
                        }
                    })
                    .collect()
            })
            .filter(|row: &Vec<String>| row.iter().any(|c| !c.trim().is_empty()))
            .collect();
        if rows.is_empty() {
            out.push_str("(empty)\n\n");
            continue;
        }
        out.push_str(&md_table(without_empty_columns(rows)));
        out.push_str("\n\n");
        if out.len() > MAX_OUTPUT_BYTES {
            return Err("Spreadsheet output exceeds limit".into());
        }
    }
    Ok(out.trim().to_string())
}

// ---------------------------------------------------------------------------------------------
// DOC
// ---------------------------------------------------------------------------------------------

/// Reads the piece table of a Word 97-2003 file and returns the main document text.
fn doc_main_text(word: &[u8], table: &[u8]) -> Result<String, String> {
    let bad = || "The Word file is damaged or uses an unsupported layout".to_string();
    let ccp_text = u32_at(word, 0x4C).ok_or_else(bad)? as usize;
    let fc_clx = u32_at(word, 0x1A2).ok_or_else(bad)? as usize;
    let lcb_clx = u32_at(word, 0x1A6).ok_or_else(bad)? as usize;
    let clx = table
        .get(fc_clx..fc_clx.checked_add(lcb_clx).ok_or_else(bad)?)
        .ok_or_else(bad)?;

    // Skip the property-modifier entries (type 1); the piece table is type 2.
    let mut i = 0;
    let plc = loop {
        match clx.get(i) {
            Some(1) => i += 3 + usize::from(u16_at(clx, i + 1).ok_or_else(bad)?),
            Some(2) => {
                let len = u32_at(clx, i + 1).ok_or_else(bad)? as usize;
                break clx.get(i + 5..i + 5 + len).ok_or_else(bad)?;
            }
            _ => return Err(bad()),
        }
    };
    let pieces = plc.len().checked_sub(4).ok_or_else(bad)? / 12;
    let mut text = String::new();
    let mut chars_done = 0usize;
    for k in 0..pieces {
        let cp_start = u32_at(plc, 4 * k).ok_or_else(bad)? as usize;
        let cp_end = u32_at(plc, 4 * (k + 1)).ok_or_else(bad)? as usize;
        let fc = u32_at(plc, 4 * (pieces + 1) + 8 * k + 2).ok_or_else(bad)?;
        let wanted = cp_end
            .saturating_sub(cp_start)
            .min(ccp_text.saturating_sub(chars_done));
        if wanted == 0 {
            break;
        }
        let compressed = fc & 0x4000_0000 != 0;
        let offset = (fc & 0x3FFF_FFFF) as usize;
        if compressed {
            let start = offset / 2;
            text.push_str(&cp1252(word.get(start..start + wanted).ok_or_else(bad)?));
        } else {
            text.push_str(&utf16(
                word.get(offset..offset + wanted * 2).ok_or_else(bad)?,
            ));
        }
        chars_done += wanted;
    }
    Ok(text)
}

struct OpenField {
    code: String,
    in_result: bool,
    url: Option<String>,
    start: usize,
}

/// Control characters of Word text: `\r` paragraph, `\x07` cell/row end, `\x0B` line break,
/// `\x13 \x14 \x15` field begin/separator/end.
fn doc_text_to_blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut fields: Vec<OpenField> = Vec::new();

    fn flush_table(blocks: &mut Vec<Block>, table: &mut Vec<Vec<String>>) {
        if !table.is_empty() {
            let md = md_table(std::mem::take(table));
            if !md.is_empty() {
                blocks.push(Block::Text(md));
            }
        }
    }

    for ch in text.chars() {
        match ch {
            '\u{13}' => fields.push(OpenField {
                code: String::new(),
                in_result: false,
                url: None,
                start: cur.len(),
            }),
            '\u{14}' => {
                if let Some(f) = fields.last_mut() {
                    f.in_result = true;
                    f.url = hyperlink_target(&f.code);
                    f.start = cur.len();
                }
            }
            '\u{15}' => {
                if let Some(f) = fields.pop() {
                    if !f.in_result {
                        continue;
                    }
                    if let Some(url) = f.url {
                        // The text of a link can go on past the end of its paragraph.
                        let shown = cur.get(f.start..).unwrap_or_default().trim().to_string();
                        if !shown.is_empty() {
                            cur.truncate(f.start);
                            cur.push_str(&format!("[{shown}]({url})"));
                        }
                    }
                }
            }
            _ if fields.last().is_some_and(|f| !f.in_result) => {
                if let Some(f) = fields.last_mut() {
                    f.code.push(ch);
                }
            }
            '\r' => {
                let paragraph = finish_inline(&cur, "\n");
                cur.clear();
                if !paragraph.is_empty() {
                    flush_table(&mut blocks, &mut table);
                    blocks.push(Block::Text(paragraph));
                }
            }
            '\u{7}' => {
                let cell = finish_inline(&cur, "<br>");
                cur.clear();
                if cell.is_empty() {
                    if !row.is_empty() {
                        table.push(std::mem::take(&mut row));
                    }
                } else {
                    row.push(cell);
                }
            }
            '\u{B}' => cur.push(BREAK),
            '\u{C}' | '\u{1}' | '\u{2}' | '\u{5}' | '\u{8}' | '\u{1F}' => {}
            '\u{1E}' => cur.push('-'),
            '\t' => cur.push(' '),
            c if c.is_control() => {}
            c => cur.push(c),
        }
    }
    let tail = finish_inline(&cur, "\n");
    if !tail.is_empty() {
        flush_table(&mut blocks, &mut table);
        blocks.push(Block::Text(tail));
    }
    if !row.is_empty() {
        table.push(row);
    }
    flush_table(&mut blocks, &mut table);
    blocks
}

pub(crate) fn doc_to_markdown(path: &Path) -> Result<String, String> {
    let mut cf = open_compound(path, "DOC")?;
    let word = read_stream(&mut cf, "/WordDocument")
        .ok_or_else(|| "The file is not a Word binary document".to_string())?;
    if u16_at(&word, 0) != Some(0xA5EC) {
        return Err("Unsupported Word file version (only Word 97-2003 .doc)".into());
    }
    let flags = u16_at(&word, 0x0A).unwrap_or(0);
    if flags & 0x0100 != 0 {
        return Err("The Word document is encrypted".into());
    }
    let table_name = if flags & 0x0200 != 0 {
        "/1Table"
    } else {
        "/0Table"
    };
    let table = read_stream(&mut cf, table_name)
        .ok_or_else(|| "The Word document has no table stream".to_string())?;
    let text = doc_main_text(&word, &table)?;
    Ok(cap_output(
        join_blocks(&doc_text_to_blocks(&text)).trim().to_string(),
    ))
}

// ---------------------------------------------------------------------------------------------
// PPT
// ---------------------------------------------------------------------------------------------

enum SlideItem {
    Text(u32, String),
    OutlineRef(usize),
}

#[derive(Default)]
struct PptWalk {
    /// Slides in file order: items found inside each Slide container.
    slides: Vec<Vec<SlideItem>>,
    /// SlideListWithText (slides): one group of (kind, text) per SlidePersistAtom.
    outline: Vec<(u32, Vec<(u32, String)>)>,
    /// Notes pages: (slide id they belong to, text).
    notes: Vec<(u32, String)>,
    in_slide: bool,
    in_outline_slides: bool,
    in_notes: bool,
    last_kind: u32,
    notes_slide_ref: u32,
    notes_text: Vec<String>,
}

const PPT_SLIDE: u16 = 0x03EE;
const PPT_NOTES: u16 = 0x03F0;
const PPT_NOTES_ATOM: u16 = 0x03F1;
const PPT_MAIN_MASTER: u16 = 0x03F8;
const PPT_SLIDE_LIST: u16 = 0x0FF0;
const PPT_PERSIST_ATOM: u16 = 0x03F3;
const PPT_TEXT_HEADER: u16 = 0x0F9F;
const PPT_TEXT_CHARS: u16 = 0x0FA0;
const PPT_TEXT_BYTES: u16 = 0x0FA8;
const PPT_OUTLINE_REF: u16 = 0x0F9E;

fn ppt_walk(data: &[u8], start: usize, end: usize, depth: usize, w: &mut PptWalk) {
    if depth > 30 {
        return;
    }
    let mut pos = start;
    while pos + 8 <= end {
        let (Some(ver_inst), Some(kind), Some(len)) = (
            u16_at(data, pos),
            u16_at(data, pos + 2),
            u32_at(data, pos + 4),
        ) else {
            return;
        };
        let body = pos + 8;
        let Some(body_end) = body.checked_add(len as usize).filter(|e| *e <= end) else {
            return;
        };
        let container = ver_inst & 0xF == 0xF;
        let instance = ver_inst >> 4;
        let payload = &data[body..body_end];

        if container {
            match kind {
                // Slide masters carry template text, not content.
                PPT_MAIN_MASTER => {}
                PPT_SLIDE => {
                    w.slides.push(Vec::new());
                    w.in_slide = true;
                    ppt_walk(data, body, body_end, depth + 1, w);
                    w.in_slide = false;
                }
                PPT_NOTES => {
                    w.in_notes = true;
                    w.notes_slide_ref = 0;
                    w.notes_text.clear();
                    ppt_walk(data, body, body_end, depth + 1, w);
                    w.in_notes = false;
                    if !w.notes_text.is_empty() {
                        w.notes.push((w.notes_slide_ref, w.notes_text.join("\n")));
                    }
                }
                PPT_SLIDE_LIST => {
                    w.in_outline_slides = instance == 0;
                    ppt_walk(data, body, body_end, depth + 1, w);
                    w.in_outline_slides = false;
                }
                _ => ppt_walk(data, body, body_end, depth + 1, w),
            }
        } else {
            match kind {
                PPT_NOTES_ATOM if w.in_notes => w.notes_slide_ref = u32_at(payload, 0).unwrap_or(0),
                PPT_PERSIST_ATOM if w.in_outline_slides => {
                    w.outline
                        .push((u32_at(payload, 12).unwrap_or(0), Vec::new()));
                }
                PPT_TEXT_HEADER => w.last_kind = u32_at(payload, 0).unwrap_or(4),
                PPT_OUTLINE_REF if w.in_slide => {
                    if let (Some(slide), Some(idx)) = (w.slides.last_mut(), u32_at(payload, 0)) {
                        slide.push(SlideItem::OutlineRef(idx as usize));
                    }
                }
                PPT_TEXT_CHARS | PPT_TEXT_BYTES => {
                    let text = if kind == PPT_TEXT_CHARS {
                        utf16(payload)
                    } else {
                        cp1252(payload)
                    };
                    if w.in_notes {
                        let t = text.replace('\r', "\n").replace('\u{b}', " ");
                        if !t.trim().is_empty() {
                            w.notes_text.push(t.trim().to_string());
                        }
                    } else if w.in_outline_slides {
                        if let Some(group) = w.outline.last_mut() {
                            group.1.push((w.last_kind, text));
                        }
                    } else if w.in_slide {
                        if let Some(slide) = w.slides.last_mut() {
                            slide.push(SlideItem::Text(w.last_kind, text));
                        }
                    }
                }
                _ => {}
            }
        }
        pos = body_end;
    }
}

fn ppt_text_blocks(kind: u32, text: &str, out: &mut Vec<Block>) {
    let paragraphs: Vec<String> = text
        .split(['\r', '\n'])
        .map(|p| {
            p.replace('\u{b}', " ")
                .replace('\u{0}', "")
                .trim()
                .to_string()
        })
        .filter(|p| !p.is_empty())
        .collect();
    match kind {
        0 | 6 => {
            if !paragraphs.is_empty() {
                out.push(Block::Text(format!("### {}", paragraphs.join(" "))));
            }
        }
        1 | 5 | 7 | 8 => {
            for p in paragraphs {
                out.push(Block::Item(format!("- {p}")));
            }
        }
        _ => {
            for p in paragraphs {
                out.push(Block::Text(p));
            }
        }
    }
}

pub(crate) fn ppt_to_markdown(path: &Path) -> Result<String, String> {
    let mut cf = open_compound(path, "PPT")?;
    let data = read_stream(&mut cf, "/PowerPoint Document")
        .ok_or_else(|| "The file is not a PowerPoint binary document".to_string())?;
    let mut walk = PptWalk::default();
    ppt_walk(&data, 0, data.len(), 0, &mut walk);

    // Slides without Slide containers (rare): fall back to the outline text.
    let count = walk.slides.len().max(walk.outline.len());
    if count == 0 {
        return Err("No slides found in the PPT".into());
    }
    let mut out = String::new();
    for i in 0..count {
        let mut blocks: Vec<Block> = Vec::new();
        let outline = walk.outline.get(i);
        match walk.slides.get(i).filter(|s| !s.is_empty()) {
            Some(items) => {
                for item in items {
                    match item {
                        SlideItem::Text(kind, text) => ppt_text_blocks(*kind, text, &mut blocks),
                        SlideItem::OutlineRef(idx) => {
                            if let Some((kind, text)) = outline.and_then(|o| o.1.get(*idx)) {
                                ppt_text_blocks(*kind, text, &mut blocks);
                            }
                        }
                    }
                }
            }
            None => {
                if let Some(o) = outline {
                    for (kind, text) in &o.1 {
                        ppt_text_blocks(*kind, text, &mut blocks);
                    }
                }
            }
        }
        out.push_str(&format!("## Slide {}\n\n", i + 1));
        let body = join_blocks(&blocks);
        if !body.is_empty() {
            out.push_str(&body);
            out.push_str("\n\n");
        }
        if let Some(slide_id) = outline.map(|o| o.0) {
            if let Some((_, notes)) = walk.notes.iter().find(|(id, _)| *id == slide_id) {
                out.push_str("### Notes\n\n");
                out.push_str(notes);
                out.push_str("\n\n");
            }
        }
        if out.len() > MAX_OUTPUT_BYTES {
            out = cap_output(out);
            break;
        }
    }
    Ok(out.trim().to_string())
}

#[cfg(test)]
#[test]
fn a_link_that_goes_on_in_the_next_paragraph_does_not_stop_the_reading() {
    let text = "Some long text \u{13}HYPERLINK \"https://e.org\"\u{14}first\rb\u{15} end\r";
    let blocks = doc_text_to_blocks(text);
    let md = join_blocks(&blocks);
    assert!(
        md.contains("Some long text first") && md.contains("b end"),
        "{md}"
    );
}
