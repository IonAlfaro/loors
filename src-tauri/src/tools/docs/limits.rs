#![allow(unused_imports)]

use super::*;
use regex::Regex;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use zip::ZipArchive;

/// Maximum plain-text file size read into memory (2MB).
pub const MAX_FILE_SIZE: u64 = 2 * 1024 * 1024;
/// Maximum size for binary/container documents and OCR images (32MB).
pub const MAX_DOCUMENT_FILE_SIZE: u64 = 32 * 1024 * 1024;
pub(super) const MAX_ARCHIVE_EXPANDED: u64 = 64 * 1024 * 1024;
pub(super) const MAX_ARCHIVE_ENTRIES: usize = 4096;
pub(super) const MAX_ENTRY_TEXT_BYTES: u64 = 16 * 1024 * 1024;

pub fn is_rich_document_ext(ext: &str) -> bool {
    matches!(ext, "pdf" | "docx" | "odt" | "xlsx" | "pptx" | "epub")
}

pub fn is_ocr_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tiff" | "tif"
    )
}

pub(super) fn checked_archive(file: File) -> Result<ZipArchive<File>, String> {
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid ZIP: {e}"))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err("Too many archive entries".into());
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        total = total
            .checked_add(entry.size())
            .ok_or("Archive size overflow")?;
        if total > MAX_ARCHIVE_EXPANDED {
            return Err("Archive expanded size exceeds limit".into());
        }
    }
    Ok(archive)
}

pub(super) fn read_bounded_limit(
    reader: impl Read,
    output: &mut String,
    limit: u64,
) -> std::io::Result<()> {
    reader.take(limit + 1).read_to_string(output)?;
    if output.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Document entry exceeds size limit",
        ));
    }
    Ok(())
}

pub(super) fn read_bounded(reader: impl Read, output: &mut String) -> std::io::Result<()> {
    read_bounded_limit(reader, output, MAX_FILE_SIZE)
}

/// Synchronous version of `read_document_or_text` for use inside `spawn_blocking` and RAG indexing.
pub fn read_document_or_text_sync(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Document is not a regular file".into());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let max_len = if is_rich_document_ext(&ext) || is_ocr_image_ext(&ext) || ext == "csv" {
        MAX_DOCUMENT_FILE_SIZE
    } else {
        MAX_FILE_SIZE
    };
    if metadata.len() > max_len {
        return Err(format!(
            "File too large ({} bytes, maximum {} MiB): {}",
            metadata.len(),
            max_len / (1024 * 1024),
            path.display()
        ));
    }

    match ext.as_str() {
        "docx" => extract_docx(path),
        "odt" => extract_odt(path),
        "xlsx" => extract_xlsx(path),
        "pptx" => extract_pptx(path),
        "epub" => extract_epub(path),
        "pdf" => extract_pdf_sync(path),
        ext if is_ocr_image_ext(ext) => {
            let text = ocr_image_file(path)?;
            Ok(format!("--- [Imagen OCR] ---\n{}", text.trim()))
        }
        "csv" => {
            let mut text = String::new();
            File::open(path)
                .and_then(|f| read_bounded_limit(f, &mut text, MAX_ENTRY_TEXT_BYTES))
                .map_err(|e| format!("Error reading file: {e}"))?;
            Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
        }
        _ => {
            let mut text = String::new();
            File::open(path)
                .and_then(|f| read_bounded(f, &mut text))
                .map_err(|e| format!("Error reading file: {e}"))?;
            Ok(text)
        }
    }
}

/// Extracts readable text/Markdown from document formats (.pdf, .docx, .xlsx, .pptx, .odt, .epub),
/// OCR images (.png, .jpg, .webp, .bmp, .tiff), or reads plain UTF-8 text files directly.
pub async fn read_document_or_text(path: &Path) -> Result<String, String> {
    let owned = path.to_owned();
    tokio::task::spawn_blocking(move || read_document_or_text_sync(&owned))
        .await
        .map_err(|e| format!("Could not process the document: {e}"))?
}

/// Filters extracted document text to a 1-based page/slide/chapter range if markers are present.
pub fn slice_document_pages(
    content: &str,
    start_page: Option<usize>,
    end_page: Option<usize>,
) -> String {
    if start_page.is_none() && end_page.is_none() {
        return content.to_string();
    }
    let min_p = start_page.unwrap_or(1).max(1);
    let max_p = end_page.unwrap_or(usize::MAX);
    let re_marker =
        Regex::new(r"^(?:---\s*\[(?:Page|Chapter)\s+(\d+)|##\s*Slide\s+(\d+))").unwrap();

    let mut sections: Vec<(usize, Vec<&str>)> = Vec::new();
    let mut preamble: Vec<&str> = Vec::new();
    let mut current_num: Option<usize> = None;
    let mut current_lines: Vec<&str> = Vec::new();

    for line in content.lines() {
        if let Some(caps) = re_marker.captures(line.trim()) {
            if let Some(n) = current_num.take() {
                sections.push((n, std::mem::take(&mut current_lines)));
            }
            let num = caps
                .get(1)
                .or_else(|| caps.get(2))
                .and_then(|m| m.as_str().parse::<usize>().ok())
                .unwrap_or(1);
            current_num = Some(num);
            current_lines.push(line);
        } else if current_num.is_some() {
            current_lines.push(line);
        } else {
            preamble.push(line);
        }
    }
    if let Some(n) = current_num {
        sections.push((n, current_lines));
    }

    if sections.is_empty() {
        return content.to_string();
    }

    let mut out: Vec<&str> = Vec::new();
    if !preamble.is_empty() && min_p <= 1 {
        out.extend(preamble);
    }
    for (num, lines) in sections {
        if num >= min_p && num <= max_p {
            out.extend(lines);
        }
    }
    if out.is_empty() {
        format!(
            "No pages found in range {}..{}.",
            min_p,
            if max_p == usize::MAX {
                "fin".to_string()
            } else {
                max_p.to_string()
            }
        )
    } else {
        out.join("\n")
    }
}

pub(super) fn decode_xml_entities(input: &str) -> String {
    static ENTITY: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"&(?:amp|lt|gt|quot|apos|nbsp|#[0-9]+|#x[0-9a-fA-F]+);")
            .expect("valid XML entity regex")
    });
    ENTITY
        .replace_all(input, |captures: &regex::Captures<'_>| {
            let entity = &captures[0];
            let value = match &entity[1..entity.len() - 1] {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                raw => {
                    let digits = &raw[1..];
                    let code = if let Some(hex) = digits.strip_prefix('x') {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        digits.parse().ok()
                    };
                    code.and_then(char::from_u32)
                }
            };
            value
                .map(|c| c.to_string())
                .unwrap_or_else(|| entity.to_string())
        })
        .into_owned()
}

pub(super) fn extract_docx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open DOCX: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut doc = archive
        .by_name("word/document.xml")
        .map_err(|_| "El DOCX no contiene word/document.xml".to_string())?;
    let mut xml = String::new();
    read_bounded_limit(&mut doc, &mut xml, MAX_ENTRY_TEXT_BYTES)
        .map_err(|e| format!("Error reading the DOCX XML: {e}"))?;

    let xml = xml
        .replace("</w:p>", "\n")
        .replace("<w:br/>", "\n")
        .replace("<w:br />", "\n")
        .replace("</w:tc>", " | ")
        .replace("<w:tab/>", "\t");
    let re_tags = Regex::new(r"<[^>]+>").unwrap();
    let stripped = re_tags.replace_all(&xml, "");
    let decoded = decode_xml_entities(&stripped);
    let cleaned: Vec<&str> = decoded
        .lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect();
    Ok(cleaned.join("\n"))
}

pub(super) fn extract_odt(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open ODT: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut doc = archive
        .by_name("content.xml")
        .map_err(|_| "El ODT no contiene content.xml".to_string())?;
    let mut xml = String::new();
    read_bounded_limit(&mut doc, &mut xml, MAX_ENTRY_TEXT_BYTES)
        .map_err(|e| format!("Could not read content.xml of the ODT: {e}"))?;

    let xml = xml
        .replace("</text:p>", "\n")
        .replace("</text:h>", "\n")
        .replace("<text:line-break/>", "\n")
        .replace("</table:table-cell>", " | ");
    let re_tags = Regex::new(r"<[^>]+>").unwrap();
    let stripped = re_tags.replace_all(&xml, "");
    let decoded = decode_xml_entities(&stripped);
    Ok(decoded
        .lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

pub(super) fn extract_xlsx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open XLSX: {e}"))?;
    let mut archive = checked_archive(file)?;

    // Load shared strings if present
    let mut shared: Vec<String> = Vec::new();
    if let Ok(mut ss_file) = archive.by_name("xl/sharedStrings.xml") {
        let mut ss_xml = String::new();
        if read_bounded_limit(&mut ss_file, &mut ss_xml, MAX_ENTRY_TEXT_BYTES).is_ok() {
            let re_si = Regex::new(r"(?s)<si[^>]*>(.*?)</si>").unwrap();
            let re_t = Regex::new(r"(?s)<t[^>]*>(.*?)</t>").unwrap();
            for cap in re_si.captures_iter(&ss_xml) {
                let mut val = String::new();
                for tcap in re_t.captures_iter(&cap[1]) {
                    val.push_str(&decode_xml_entities(&tcap[1]));
                }
                shared.push(val);
            }
        }
    }

    let mut sheet_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|f| f.name().ok().map(|n| n.into_owned()))
        })
        .filter(|name| name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml"))
        .collect();
    sheet_names.sort();

    if sheet_names.is_empty() {
        return Err("No xl/worksheets/sheet*.xml sheets found in the XLSX.".to_string());
    }

    let re_row = Regex::new(r"(?s)<row[^>]*>(.*?)</row>").unwrap();
    let re_cell = Regex::new(r#"(?s)<c\b([^>]*)>(.*?)</c>"#).unwrap();
    let re_v = Regex::new(r"(?s)<v>(.*?)</v>").unwrap();
    let re_is = Regex::new(r"(?s)<t[^>]*>(.*?)</t>").unwrap();
    let re_type_s = Regex::new(r#"t\s*=\s*["']s["']"#).unwrap();

    let mut out = String::new();
    for sname in sheet_names {
        let Ok(mut sf) = archive.by_name(&sname) else {
            continue;
        };
        let mut sxml = String::new();
        if read_bounded_limit(&mut sf, &mut sxml, MAX_ENTRY_TEXT_BYTES).is_err() {
            continue;
        }
        let label = sname
            .trim_start_matches("xl/worksheets/")
            .trim_end_matches(".xml");
        out.push_str(&format!("## {label}\n"));
        for rcap in re_row.captures_iter(&sxml) {
            let mut cells = Vec::new();
            for ccap in re_cell.captures_iter(&rcap[1]) {
                let attrs = &ccap[1];
                let inner = &ccap[2];
                let cell_val = if re_type_s.is_match(attrs) {
                    re_v.captures(inner)
                        .and_then(|vc| vc[1].trim().parse::<usize>().ok())
                        .and_then(|idx| shared.get(idx))
                        .cloned()
                        .unwrap_or_default()
                } else if let Some(vc) = re_v.captures(inner) {
                    decode_xml_entities(vc[1].trim())
                } else {
                    re_is
                        .captures_iter(inner)
                        .map(|tc| decode_xml_entities(&tc[1]))
                        .collect::<String>()
                };
                let cell_val = cell_val.replace('\n', " ");
                if cells
                    .iter()
                    .map(String::len)
                    .sum::<usize>()
                    .saturating_add(cell_val.len())
                    > MAX_ENTRY_TEXT_BYTES as usize
                {
                    return Err("Spreadsheet row exceeds output limit".into());
                }
                cells.push(cell_val);
            }
            if cells.iter().any(|c| !c.trim().is_empty()) {
                if out
                    .len()
                    .saturating_add(cells.iter().map(String::len).sum::<usize>())
                    .saturating_add(cells.len() * 3 + 5)
                    > MAX_ENTRY_TEXT_BYTES as usize
                {
                    return Err("Spreadsheet output exceeds limit".into());
                }
                out.push_str(&format!("| {} |\n", cells.join(" | ")));
            }
        }
        out.push('\n');
    }
    Ok(out.trim().to_string())
}

pub(super) fn extract_pptx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open PPTX: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut slide_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|f| f.name().ok().map(|n| n.into_owned()))
        })
        .filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
        .collect();
    slide_names.sort_by_key(|n| {
        n.trim_start_matches("ppt/slides/slide")
            .trim_end_matches(".xml")
            .parse::<usize>()
            .unwrap_or(9999)
    });

    let re_t = Regex::new(r"(?s)<a:t[^>]*>(.*?)</a:t>").unwrap();
    let re_p = Regex::new(r"(?s)<a:p\b[^>]*>(.*?)</a:p>").unwrap();
    let mut out = String::new();

    for (idx, sname) in slide_names.iter().enumerate() {
        let Ok(mut sf) = archive.by_name(sname) else {
            continue;
        };
        let mut sxml = String::new();
        if read_bounded(&mut sf, &mut sxml).is_err() {
            continue;
        }
        out.push_str(&format!("## Slide {}\n", idx + 1));
        for pcap in re_p.captures_iter(&sxml) {
            let line: String = re_t
                .captures_iter(&pcap[1])
                .map(|c| decode_xml_entities(&c[1]))
                .collect();
            if !line.trim().is_empty() {
                out.push_str(line.trim());
                out.push('\n');
            }
        }
        out.push('\n');
    }
    Ok(out.trim().to_string())
}

pub(super) fn extract_epub(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open EPUB: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut html_files: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|f| f.name().ok().map(|n| n.into_owned()))
        })
        .filter(|n| n.ends_with(".xhtml") || n.ends_with(".html") || n.ends_with(".htm"))
        .collect();
    html_files.sort();

    let mut out = String::new();
    let mut chap_idx = 0usize;
    for hf in html_files {
        let Ok(mut entry) = archive.by_name(&hf) else {
            continue;
        };
        let mut raw = String::new();
        if read_bounded_limit(&mut entry, &mut raw, MAX_ENTRY_TEXT_BYTES).is_ok() {
            let md = html_to_clean_markdown(&raw);
            if !md.trim().is_empty() {
                chap_idx += 1;
                out.push_str(&format!("--- [Chapter {chap_idx}] ---\n"));
                out.push_str(&md);
                out.push_str("\n\n");
            }
        }
        if out.len() > 4 * 1024 * 1024 {
            break;
        }
    }
    Ok(out.trim().to_string())
}
