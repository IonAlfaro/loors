//! Layout-aware PDF text: reads text positions from the page content stream, rebuilds rows and
//! columns, and renders table-like regions as Markdown tables (the same idea MarkItDown uses
//! for forms and statements). Pages that do not look tabular return `None` so the caller keeps
//! the plain reading-order text.

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Encoding, Object, ObjectId};
use std::collections::BTreeMap;

/// Average glyph advance as a fraction of the font size; exact widths are not needed to find
/// columns, which are tens of points apart.
const AVG_ADVANCE: f32 = 0.5;
const MAX_WORDS_PER_PAGE: usize = 60_000;

#[derive(Clone)]
struct Word {
    x0: f32,
    x1: f32,
    y: f32,
    size: f32,
    text: String,
}

type Matrix = [f32; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a x b`: apply `a` first, then `b` (PDF row-vector convention).
fn mul(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn num(o: &Object) -> Option<f32> {
    o.as_float().ok()
}

fn nums(ops: &[Object]) -> Vec<f32> {
    ops.iter().filter_map(num).collect()
}

struct TextState {
    ctm: Matrix,
    stack: Vec<Matrix>,
    tm: Matrix,
    tlm: Matrix,
    leading: f32,
    font_size: f32,
}

impl TextState {
    fn new() -> Self {
        TextState {
            ctm: IDENTITY,
            stack: Vec::new(),
            tm: IDENTITY,
            tlm: IDENTITY,
            leading: 0.0,
            font_size: 10.0,
        }
    }

    fn move_line(&mut self, tx: f32, ty: f32) {
        self.tlm = mul([1.0, 0.0, 0.0, 1.0, tx, ty], self.tlm);
        self.tm = self.tlm;
    }

    /// Effective font size on the page (text scale combined with the CTM).
    fn scale(&self) -> f32 {
        let m = mul(self.tm, self.ctm);
        (m[0] * m[0] + m[1] * m[1]).sqrt().max(0.01)
    }
}

/// Characters of one text-showing operation with their x positions.
struct Run {
    chars: Vec<(char, f32)>,
    x: f32,
}

fn page_words(doc: &Document, page_id: ObjectId) -> Option<Vec<Word>> {
    let fonts = doc.get_page_fonts(page_id).ok()?;
    let encodings: BTreeMap<Vec<u8>, Encoding> = fonts
        .into_iter()
        .filter_map(|(name, font)| font.get_font_encoding(doc).ok().map(|e| (name, e)))
        .collect();
    let content = Content::decode(&doc.get_page_content(page_id).ok()?).ok()?;

    let mut st = TextState::new();
    let mut encoding: Option<&Encoding> = None;
    let mut words: Vec<Word> = Vec::new();

    for op in &content.operations {
        let args = nums(&op.operands);
        match op.operator.as_str() {
            "q" => st.stack.push(st.ctm),
            "Q" => {
                if let Some(m) = st.stack.pop() {
                    st.ctm = m;
                }
            }
            "cm" if args.len() == 6 => {
                st.ctm = mul(
                    [args[0], args[1], args[2], args[3], args[4], args[5]],
                    st.ctm,
                )
            }
            "BT" => {
                st.tm = IDENTITY;
                st.tlm = IDENTITY;
            }
            "Tm" if args.len() == 6 => {
                st.tm = [args[0], args[1], args[2], args[3], args[4], args[5]];
                st.tlm = st.tm;
            }
            "Td" if args.len() == 2 => st.move_line(args[0], args[1]),
            "TD" if args.len() == 2 => {
                st.leading = -args[1];
                st.move_line(args[0], args[1]);
            }
            "TL" if args.len() == 1 => st.leading = args[0],
            "T*" => st.move_line(0.0, -st.leading),
            "Tf" => {
                if let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                    encoding = encodings.get(name);
                }
                if let Some(size) = op.operands.get(1).and_then(num) {
                    st.font_size = size.abs().max(0.01);
                }
            }
            "Tj" | "'" | "\"" | "TJ" => {
                if matches!(op.operator.as_str(), "'" | "\"") {
                    st.move_line(0.0, -st.leading);
                }
                let Some(enc) = encoding else { continue };
                let size = st.font_size * st.scale();
                let pos = mul(st.tm, st.ctm);
                let mut run = Run {
                    chars: Vec::new(),
                    x: pos[4],
                };
                let adv = size * AVG_ADVANCE;
                let mut shown = 0.0f32; // advance in text space, scaled by font size
                let show = |bytes: &[u8], run: &mut Run, shown: &mut f32| {
                    if let Ok(text) = Document::decode_text(enc, bytes) {
                        for ch in text.chars() {
                            run.chars.push((ch, run.x));
                            run.x += adv;
                            *shown += st.font_size * AVG_ADVANCE;
                        }
                    }
                };
                let operands: Vec<&Object> = match op.operator.as_str() {
                    "\"" => op.operands.iter().skip(2).collect(),
                    _ => op.operands.iter().collect(),
                };
                for operand in operands {
                    match operand {
                        Object::String(bytes, _) => show(bytes, &mut run, &mut shown),
                        Object::Array(items) => {
                            for item in items {
                                match item {
                                    Object::String(bytes, _) => show(bytes, &mut run, &mut shown),
                                    other => {
                                        if let Some(n) = num(other) {
                                            // Thousandths of an em; negative moves right.
                                            let dx = -n / 1000.0 * size;
                                            if dx > size * 0.2 {
                                                run.chars.push((' ', run.x));
                                            }
                                            run.x += dx;
                                            shown += -n / 1000.0 * st.font_size;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                split_words(&run, pos[5], size, adv, &mut words);
                // Advance the text matrix by what was shown.
                st.tm = mul([1.0, 0.0, 0.0, 1.0, shown, 0.0], st.tm);
                if words.len() > MAX_WORDS_PER_PAGE {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(words)
}

fn split_words(run: &Run, y: f32, size: f32, adv: f32, out: &mut Vec<Word>) {
    let mut current: Option<Word> = None;
    for &(ch, x) in &run.chars {
        if ch.is_whitespace() {
            if let Some(w) = current.take() {
                out.push(w);
            }
            continue;
        }
        match current.as_mut() {
            Some(w) => {
                w.text.push(ch);
                w.x1 = x + adv;
            }
            None => {
                current = Some(Word {
                    x0: x,
                    x1: x + adv,
                    y,
                    size,
                    text: ch.to_string(),
                })
            }
        }
    }
    if let Some(w) = current {
        out.push(w);
    }
}

fn media_width(doc: &Document, page_id: ObjectId) -> f32 {
    let mut dict: Option<&Dictionary> = doc.get_dictionary(page_id).ok();
    for _ in 0..8 {
        let Some(d) = dict else { break };
        if let Ok(obj) = d.get(b"MediaBox") {
            let resolved = doc.dereference(obj).map(|(_, o)| o).unwrap_or(obj);
            if let Ok(arr) = resolved.as_array() {
                let v: Vec<f32> = arr
                    .iter()
                    .filter_map(|o| doc.dereference(o).ok().and_then(|(_, o)| num(o)))
                    .collect();
                if v.len() == 4 && (v[2] - v[0]).abs() > 1.0 {
                    return (v[2] - v[0]).abs();
                }
            }
        }
        dict = d
            .get(b"Parent")
            .ok()
            .and_then(|p| p.as_reference().ok())
            .and_then(|id| doc.get_dictionary(id).ok());
    }
    612.0
}

struct Row {
    y: f32,
    words: Vec<Word>,
}

/// Groups words into text lines: same baseline within a fraction of the font size.
fn build_rows(mut words: Vec<Word>) -> Vec<Row> {
    words.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x0.total_cmp(&b.x0)));
    let mut rows: Vec<Row> = Vec::new();
    for w in words {
        let tolerance = (w.size * 0.4).max(2.0);
        match rows.last_mut() {
            Some(row) if (row.y - w.y).abs() <= tolerance => row.words.push(w),
            _ => rows.push(Row {
                y: w.y,
                words: vec![w],
            }),
        }
    }
    for row in &mut rows {
        row.words.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    rows
}

fn row_text(row: &Row) -> String {
    row.words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_partial_number(text: &str) -> bool {
    text.strip_prefix('.')
        .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// Number of x-groups in a row, where a gap above `GROUP_GAP` points starts a new group, plus the
/// start of each group.
fn group_starts(row: &Row) -> Vec<f32> {
    const GROUP_GAP: f32 = 50.0;
    let mut starts = Vec::new();
    let mut prev_end: Option<f32> = None;
    for w in &row.words {
        if prev_end.is_none_or(|e| w.x0 - e > GROUP_GAP) {
            starts.push(w.x0);
        }
        prev_end = Some(w.x1);
    }
    starts
}

/// Column left edges for the page, or `None` when the page is not form/table-like.
fn detect_columns(rows: &[Row], page_width: f32, skip: &[bool]) -> Option<Vec<f32>> {
    let mut starts: Vec<f32> = Vec::new();
    for (row, &skipped) in rows.iter().zip(skip) {
        if skipped {
            continue;
        }
        let groups = group_starts(row);
        if groups.len() >= 3 {
            starts.extend(groups);
        }
    }
    if starts.len() < 3 {
        return None;
    }
    starts.sort_by(f32::total_cmp);

    let mut gaps: Vec<f32> = starts
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g > 5.0)
        .collect();
    let tolerance = if gaps.len() >= 3 {
        gaps.sort_by(f32::total_cmp);
        let idx = ((gaps.len() as f32) * 0.7) as usize;
        gaps[idx.min(gaps.len() - 1)].clamp(25.0, 50.0)
    } else {
        35.0
    };

    let mut columns: Vec<f32> = vec![starts[0]];
    let mut last = starts[0];
    for &x in &starts[1..] {
        if x - last > tolerance {
            columns.push(x);
        }
        last = x;
    }
    let n = columns.len();
    if n < 2 {
        return None;
    }
    let avg_width = page_width / n as f32;
    let per_inch = n as f32 / (page_width / 72.0);
    let max_cols = 15.max((20.0 * page_width / 612.0) as usize);
    if avg_width < 30.0 || per_inch > 10.0 || n > max_cols {
        return None;
    }
    Some(columns)
}

fn column_of(columns: &[f32], x: f32) -> usize {
    // A word belongs to the last column that starts at most 20pt to its right.
    let mut idx = 0;
    for (i, &c) in columns.iter().enumerate() {
        if x >= c - 20.0 {
            idx = i;
        }
    }
    idx
}

fn aligned_columns(row: &Row, columns: &[f32]) -> usize {
    let mut hit = vec![false; columns.len()];
    for w in &row.words {
        if let Some((i, _)) = columns
            .iter()
            .enumerate()
            .filter(|(_, c)| (w.x0 - **c).abs() <= 40.0)
            .min_by(|a, b| (w.x0 - a.1).abs().total_cmp(&(w.x0 - b.1).abs()))
        {
            hit[i] = true;
        }
    }
    hit.iter().filter(|h| **h).count()
}

/// `.1` alone on a line belongs to the next line ("1.1 Title" split by the extractor).
fn merge_partial_numbering(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        if is_partial_number(line.trim()) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().is_empty() {
                j += 1;
            }
            if j < lines.len() {
                out.push(format!("{} {}", line.trim(), lines[j].trim()));
                i = j + 1;
                continue;
            }
        }
        out.push(line.clone());
        i += 1;
    }
    out
}

/// Markdown for one page when it looks like a form or table; `None` otherwise.
pub(super) fn page_markdown(doc: &Document, page_id: ObjectId) -> Option<String> {
    let words = page_words(doc, page_id)?;
    if words.len() < 6 {
        return None;
    }
    let page_width = media_width(doc, page_id);
    let rows = build_rows(words);

    let texts: Vec<String> = rows.iter().map(row_text).collect();
    let skip: Vec<bool> = rows
        .iter()
        .zip(&texts)
        .map(|(row, text)| {
            let width =
                row.words.last().map_or(0.0, |w| w.x1) - row.words.first().map_or(0.0, |w| w.x0);
            let paragraph = width > 0.55 * page_width && text.chars().count() > 60;
            paragraph || is_partial_number(text.trim())
        })
        .collect();

    let columns = detect_columns(&rows, page_width, &skip)?;
    let is_table_row: Vec<bool> = rows
        .iter()
        .zip(&skip)
        .map(|(row, &skipped)| !skipped && aligned_columns(row, &columns) >= 2)
        .collect();
    let table_rows = is_table_row.iter().filter(|t| **t).count();
    if table_rows * 5 < rows.len() {
        return None;
    }

    // Typical line pitch, to keep paragraph breaks as blank lines.
    let mut pitches: Vec<f32> = rows
        .windows(2)
        .map(|w| w[0].y - w[1].y)
        .filter(|p| *p > 0.0)
        .collect();
    pitches.sort_by(f32::total_cmp);
    let median_pitch = pitches.get(pitches.len() / 2).copied().unwrap_or(12.0);

    let mut lines: Vec<String> = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if is_table_row[i] {
            let start = i;
            while i < rows.len() && is_table_row[i] {
                i += 1;
            }
            if i - start >= 2 {
                let table: Vec<Vec<String>> = rows[start..i]
                    .iter()
                    .map(|row| {
                        let mut cells = vec![String::new(); columns.len()];
                        for w in &row.words {
                            let cell = &mut cells[column_of(&columns, w.x0)];
                            if !cell.is_empty() {
                                cell.push(' ');
                            }
                            cell.push_str(&w.text);
                        }
                        cells
                    })
                    .collect();
                lines.push(String::new());
                lines.extend(super::markdown::md_table(table).lines().map(str::to_string));
                lines.push(String::new());
                continue;
            }
            // A lone aligned row is just a line of text.
            i = start;
        }
        if i > 0 && rows[i - 1].y - rows[i].y > median_pitch * 1.8 {
            lines.push(String::new());
        }
        lines.push(texts[i].clone());
        i += 1;
    }
    let lines = merge_partial_numbering(lines);
    // Collapse the blank lines the table separators may have doubled up.
    let mut out = String::new();
    let mut blank = true;
    for line in lines {
        if line.trim().is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
        } else {
            out.push_str(&line);
            out.push('\n');
            blank = false;
        }
    }
    Some(out.trim().to_string())
}
