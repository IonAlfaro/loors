//! Differences between two documents, and web pages as Markdown.

use super::pdf_ocr::DiffOp;
use super::read::{decode_xml_entities, read_document_or_text};
use regex::Regex;
use std::collections::HashMap;

pub(super) fn lcs_diff_range(
    a: &[&str],
    a_start: usize,
    a_end: usize,
    b: &[&str],
    b_start: usize,
    b_end: usize,
    ops: &mut Vec<DiffOp>,
) {
    let mut i0 = a_start;
    let mut j0 = b_start;
    let mut i1 = a_end;
    let mut j1 = b_end;

    while i0 < i1 && j0 < j1 && a[i0] == b[j0] {
        ops.push(DiffOp::Equal(i0, j0));
        i0 += 1;
        j0 += 1;
    }

    let mut suffix = Vec::new();
    while i1 > i0 && j1 > j0 && a[i1 - 1] == b[j1 - 1] {
        i1 -= 1;
        j1 -= 1;
        suffix.push(DiffOp::Equal(i1, j1));
    }

    let n = i1 - i0;
    let m = j1 - j0;
    if n == 0 {
        for j in j0..j1 {
            ops.push(DiffOp::Insert(j));
        }
    } else if m == 0 {
        for i in i0..i1 {
            ops.push(DiffOp::Delete(i));
        }
    } else if n.saturating_mul(m) <= 160_000 {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if a[i0 + i] == b[j0 + j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let mut i = 0usize;
        let mut j = 0usize;
        while i < n && j < m {
            if a[i0 + i] == b[j0 + j] {
                ops.push(DiffOp::Equal(i0 + i, j0 + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(DiffOp::Delete(i0 + i));
                i += 1;
            } else {
                ops.push(DiffOp::Insert(j0 + j));
                j += 1;
            }
        }
        while i < n {
            ops.push(DiffOp::Delete(i0 + i));
            i += 1;
        }
        while j < m {
            ops.push(DiffOp::Insert(j0 + j));
            j += 1;
        }
    } else {
        for i in i0..i1 {
            ops.push(DiffOp::Delete(i));
        }
        for j in j0..j1 {
            ops.push(DiffOp::Insert(j));
        }
    }

    while let Some(op) = suffix.pop() {
        ops.push(op);
    }
}

pub(super) fn compute_line_diff_ops<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<DiffOp> {
    // Anchor on unique identical lines to split large documents cleanly
    let mut counts_a: HashMap<&str, (usize, usize)> = HashMap::new();
    for (idx, &line) in a.iter().enumerate() {
        let entry = counts_a.entry(line).or_insert((0, idx));
        entry.0 += 1;
    }
    let mut counts_b: HashMap<&str, (usize, usize)> = HashMap::new();
    for (idx, &line) in b.iter().enumerate() {
        let entry = counts_b.entry(line).or_insert((0, idx));
        entry.0 += 1;
    }

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    for (idx_a, &line) in a.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if let (Some(&(ca, _)), Some(&(cb, idx_b))) = (counts_a.get(line), counts_b.get(line)) {
            if ca == 1 && cb == 1 && anchors.last().is_none_or(|&(_, prev_b)| idx_b > prev_b) {
                anchors.push((idx_a, idx_b));
            }
        }
    }

    let mut ops = Vec::with_capacity(a.len().max(b.len()));
    let mut prev_a = 0usize;
    let mut prev_b = 0usize;
    for (anch_a, anch_b) in anchors {
        lcs_diff_range(a, prev_a, anch_a, b, prev_b, anch_b, &mut ops);
        ops.push(DiffOp::Equal(anch_a, anch_b));
        prev_a = anch_a + 1;
        prev_b = anch_b + 1;
    }
    lcs_diff_range(a, prev_a, a.len(), b, prev_b, b.len(), &mut ops);
    ops
}

pub(super) fn nearest_section_hint(lines: &[&str], up_to_line: usize) -> Option<String> {
    static HEADING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:---\s*\[(?:Page|Chapter)[^\]]+\]\s*---|#{1,4}\s+.+|(?:art[íi]culo|cl[áa]usula|cap[íi]tulo|secci[óo]n|anexo|t[íi]tulo|disposici[óo]n|section|article|clause|chapter)\s+[0-9IVXLCDMivxlcdmªº.\-]+.*)",
    )
    .expect("valid section heading regex")
    });
    let end = up_to_line.min(lines.len());
    for line in lines[..end].iter().rev() {
        let trimmed = line.trim();
        if HEADING.is_match(trimmed) {
            return Some(trimmed.chars().take(70).collect());
        }
    }
    None
}

/// Computes a multi-hunk unified "redline" diff between two extracted document texts,
/// preserving page/clause headers on every hunk.
pub fn compute_document_redline_diff(
    label_a: &str,
    text_a: &str,
    label_b: &str,
    text_b: &str,
    context_lines: usize,
) -> String {
    let norm_a = text_a.replace("\r\n", "\n");
    let norm_b = text_b.replace("\r\n", "\n");
    let lines_a: Vec<&str> = norm_a.lines().collect();
    let lines_b: Vec<&str> = norm_b.lines().collect();

    if lines_a == lines_b {
        return format!(
            "No differences between '{label_a}' and '{label_b}' ({} identical lines).",
            lines_a.len()
        );
    }

    let ops = compute_line_diff_ops(&lines_a, &lines_b);
    let ctx = context_lines.clamp(1, 10);

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut change_indices = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        match op {
            DiffOp::Insert(_) => {
                added += 1;
                change_indices.push(idx);
            }
            DiffOp::Delete(_) => {
                removed += 1;
                change_indices.push(idx);
            }
            DiffOp::Equal(_, _) => {}
        }
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(ctx);
        let end = (idx + ctx + 1).min(ops.len());
        if let Some(last) = ranges.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        ranges.push((start, end));
    }

    let mut diff_body = format!("--- a/{label_a}\n+++ b/{label_b}\n");
    for &(start, end) in &ranges {
        let first_a = ops[start..end]
            .iter()
            .find_map(|op| match *op {
                DiffOp::Equal(i, _) | DiffOp::Delete(i) => Some(i + 1),
                DiffOp::Insert(_) => None,
            })
            .unwrap_or(1);
        let first_b = ops[start..end]
            .iter()
            .find_map(|op| match *op {
                DiffOp::Equal(_, j) | DiffOp::Insert(j) => Some(j + 1),
                DiffOp::Delete(_) => None,
            })
            .unwrap_or(1);
        let count_a = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Delete(_)))
            .count();
        let count_b = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Insert(_)))
            .count();

        let hint = nearest_section_hint(&lines_b, first_b)
            .or_else(|| nearest_section_hint(&lines_a, first_a))
            .map(|h| format!(" {h}"))
            .unwrap_or_default();
        diff_body.push_str(&format!(
            "@@ -{first_a},{count_a} +{first_b},{count_b} @@{hint}\n"
        ));

        for op in &ops[start..end] {
            match *op {
                DiffOp::Equal(i, _) => diff_body.push_str(&format!("  {}\n", lines_a[i])),
                DiffOp::Delete(i) => diff_body.push_str(&format!("- {}\n", lines_a[i])),
                DiffOp::Insert(j) => diff_body.push_str(&format!("+ {}\n", lines_b[j])),
            }
        }
    }

    if diff_body.len() > 24_000 {
        let end = diff_body.floor_char_boundary(24_000);
        diff_body = format!("{}\n... [redline truncated a 24KB]", &diff_body[..end]);
    }

    format!(
        "# Document comparison (Redline)\n- Base (A): {label_a}\n- Revision (B): {label_b}\n- Summary: +{added} lines added, -{removed} lines removed in {} change block(s)\n\n```diff\n{}\n```",
        ranges.len(),
        diff_body.trim_end()
    )
}

/// Resolves two workspace-relative documents (.pdf, .docx, .odt, .xlsx, .csv, .txt, etc.)
/// and returns a structured multi-hunk redline diff.
pub async fn compare_documents_in_workspace(
    workspace: &str,
    path_a: &str,
    path_b: &str,
    context_lines: usize,
) -> Result<String, String> {
    let a_trim = path_a.trim();
    let b_trim = path_b.trim();
    if a_trim.is_empty() || b_trim.is_empty() {
        return Err("Give both paths (path_a and path_b) to compare documents.".into());
    }
    let abs_a = crate::tools::resolve_safe_path(workspace, a_trim)?;
    let abs_b = crate::tools::resolve_safe_path(workspace, b_trim)?;
    if !abs_a.is_file() {
        return Err(format!(
            "The base document '{a_trim}' does not exist or is not a file."
        ));
    }
    if !abs_b.is_file() {
        return Err(format!(
            "The revised document '{b_trim}' does not exist or is not a file."
        ));
    }
    let text_a = read_document_or_text(&abs_a)
        .await
        .map_err(|e| format!("Could not read '{a_trim}': {e}"))?;
    let text_b = read_document_or_text(&abs_b)
        .await
        .map_err(|e| format!("Could not read '{b_trim}': {e}"))?;
    Ok(compute_document_redline_diff(
        a_trim,
        &text_a,
        b_trim,
        &text_b,
        context_lines,
    ))
}

/// Extracts key article metadata (`og:image`, `twitter:image`, published date, and up to 4
/// direct HTTPS image URLs) from raw HTML before it is stripped to Markdown.
pub fn extract_html_page_meta(html: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut seen_imgs: Vec<String> = Vec::new();

    // 1. <meta property="og:image" content="..."> or <meta name="twitter:image" content="...">
    let re_meta = Regex::new(r#"(?is)<meta\b[^>]*>"#).expect("static regex is valid");
    let re_prop = Regex::new(r#"(?is)\b(?:property|name)\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("static regex is valid");
    let re_content = Regex::new(r#"(?is)\bcontent\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("static regex is valid");

    let mut published_date: Option<String> = None;

    for m in re_meta.find_iter(html) {
        let tag = m.as_str();
        let prop = re_prop
            .captures(tag)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|x| x.as_str().trim().to_lowercase())
            .unwrap_or_default();
        let content = re_content
            .captures(tag)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|x| decode_xml_entities(x.as_str().trim()))
            .unwrap_or_default();
        if content.is_empty() {
            continue;
        }
        if (prop == "og:image"
            || prop == "og:image:secure_url"
            || prop == "twitter:image"
            || prop == "twitter:image:src")
            && content.starts_with("http")
            && !content.to_lowercase().contains("/thumb/")
            && !seen_imgs.contains(&content)
        {
            seen_imgs.push(content.clone());
            lines.push(format!("- {prop}: {content}"));
        } else if published_date.is_none()
            && (prop == "article:published_time"
                || prop == "pubdate"
                || prop == "publishdate"
                || prop == "date")
        {
            published_date = Some(content);
        }
    }

    // 2. Fallback: JSON-LD "datePublished":"YYYY-MM-DD..."
    if published_date.is_none() {
        let re_ld_date =
            Regex::new(r#""datePublished"\s*:\s*"([^"]{8,40})""#).expect("static regex is valid");
        if let Some(cap) = re_ld_date.captures(html) {
            published_date = Some(cap[1].to_string());
        }
    }
    if let Some(dt) = published_date {
        lines.insert(0, format!("- published: {dt}"));
    }

    // 3. Direct HTTPS <img src="..."> URLs with image extensions (skip icons/logos/thumbs)
    let re_img = Regex::new(
        r#"(?is)<img\b[^>]*\b(?:src|data-src)\s*=\s*(?:"(https?://[^"]+)"|'(https?://[^']+)')"#,
    )
    .expect("static regex is valid");
    let mut extra_imgs = Vec::new();
    for cap in re_img.captures_iter(html) {
        let raw_u = cap
            .get(1)
            .or_else(|| cap.get(2))
            .map(|m| decode_xml_entities(m.as_str().trim()))
            .unwrap_or_default();
        let low = raw_u.to_lowercase();
        let path_part = low.split('?').next().unwrap_or(&low);
        let has_img_ext = path_part.ends_with(".jpg")
            || path_part.ends_with(".jpeg")
            || path_part.ends_with(".png")
            || path_part.ends_with(".webp")
            || path_part.ends_with(".avif");
        if !has_img_ext
            || low.contains("/thumb/")
            || low.contains("favicon")
            || low.contains("logo")
            || low.contains("avatar")
            || low.contains("icon")
            || low.contains("1x1")
            || seen_imgs.contains(&raw_u)
        {
            continue;
        }
        seen_imgs.push(raw_u.clone());
        extra_imgs.push(raw_u);
        if extra_imgs.len() >= 4 {
            break;
        }
    }
    for u in extra_imgs {
        lines.push(format!("- img: {u}"));
    }

    if lines.is_empty() {
        String::new()
    } else {
        format!("[Page metadata and images]\n{}\n\n", lines.join("\n"))
    }
}

/// Whole script, style, svg and noscript blocks. Each ends at its own closing tag: a script that
/// mentions `</svg>` or `</style>` goes on after it.
fn noise_blocks() -> Regex {
    let blocks = ["script", "style", "svg", "noscript"]
        .map(|tag| format!(r"<{tag}\b[^>]*>.*?</{tag}\s*>"))
        .join("|");
    Regex::new(&format!("(?is){blocks}")).expect("static regex is valid")
}

/// Converts HTML to clean Markdown preserving `<a href="...">text</a>` links
/// (decoding DuckDuckGo `uddg=` redirect links) and basic paragraph structure.
pub fn html_to_clean_markdown(html: &str) -> String {
    // Drop script, style, svg, noscript blocks cleanly
    let no_noise = noise_blocks().replace_all(html, " ");

    // Convert <a href="URL">TEXT</a> -> [TEXT](URL)
    let re_link =
        Regex::new(r#"(?is)<a\b[^>]*\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')[^>]*>(.*?)</a>"#)
            .expect("static regex is valid");
    let re_tags = Regex::new(r"<[^>]+>").expect("static regex is valid");

    let with_links = re_link.replace_all(&no_noise, |caps: &regex::Captures| {
        let raw_href = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("")
            .trim();
        let inner_raw = re_tags.replace_all(&caps[3], " ");
        let inner = decode_xml_entities(inner_raw.trim())
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let clean_url = normalize_search_href(raw_href);
        if clean_url.is_empty()
            || clean_url.starts_with('#')
            || clean_url.starts_with("javascript:")
        {
            inner
        } else if inner.is_empty() {
            clean_url
        } else {
            format!("[{inner}]({clean_url})")
        }
    });

    // Preserve newlines at block boundaries
    let re_blocks =
        Regex::new(r"(?i)</?(p|div|li|tr|h[1-6]|br|section|article|blockquote)\b[^>]*>")
            .expect("static regex is valid");
    let blocked = re_blocks.replace_all(&with_links, "\n");
    let stripped = re_tags.replace_all(&blocked, " ");
    let decoded = decode_xml_entities(&stripped);

    let mut out_lines = Vec::new();
    for line in decoded.lines() {
        let compact = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !compact.is_empty() {
            out_lines.push(compact);
        }
    }
    out_lines.join("\n")
}

pub(super) fn normalize_search_href(href: &str) -> String {
    let h = decode_xml_entities(href.trim());
    let full = if h.starts_with("//") {
        format!("https:{h}")
    } else {
        h
    };
    if let Some(idx) = full.find("uddg=") {
        let after = &full[idx + 5..];
        let encoded = after.split('&').next().unwrap_or(after);
        return percent_decode(encoded);
    }
    full
}

pub(super) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
