//! Reads a file as text whatever its format, with limits against oversized or hostile ones.

use super::compare_html::html_to_clean_markdown;
use super::pdf_ocr::{extract_pdf_sync, ocr_image_file};
use regex::Regex;
use std::fs::{self, File};
use std::io::Read;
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
    matches!(
        ext,
        "pdf" | "docx" | "odt" | "xlsx" | "pptx" | "epub" | "doc" | "xls" | "ppt"
    )
}

pub fn is_ocr_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tiff" | "tif"
    )
}

/// What Office saves when a file has a password: the document goes encrypted inside an old
/// compound file, not a ZIP.
pub(crate) const PROTECTED: &str = "The file is protected with a password, or is an old Office file with a new extension: open it in Office and save it without a password";

fn starts_as_ole(file: &mut File) -> bool {
    use std::io::{Seek, SeekFrom};
    let mut start = [0u8; 8];
    file.seek(SeekFrom::Start(0)).is_ok()
        && file.read_exact(&mut start).is_ok()
        && start == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

pub(crate) fn is_ole_file(path: &Path) -> bool {
    File::open(path).is_ok_and(|mut file| starts_as_ole(&mut file))
}

pub(super) fn checked_archive(mut file: File) -> Result<ZipArchive<File>, String> {
    if starts_as_ole(&mut file) {
        return Err(PROTECTED.into());
    }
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

/// A text file in the character set it was saved in: the one its first bytes announce, UTF-8, or
/// Windows-1252, which is what Excel and older Windows programs write in western Europe.
pub(crate) fn decode_text(bytes: Vec<u8>) -> Result<String, String> {
    if encoding_rs::Encoding::for_bom(&bytes).is_some() {
        return Ok(encoding_rs::UTF_8.decode(&bytes).0.into_owned());
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) if error.as_bytes().contains(&0) => Err("It is not a text file".into()),
        Err(error) => Ok(encoding_rs::WINDOWS_1252
            .decode(error.as_bytes())
            .0
            .into_owned()),
    }
}

fn read_text_file(path: &Path, limit: u64) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Error reading file: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err("Error reading file: Document entry exceeds size limit".into());
    }
    decode_text(bytes).map_err(|e| format!("Error reading file: {e}"))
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
        "doc" => super::markdown::doc_to_markdown(path),
        "xls" => super::markdown::xls_to_markdown(path),
        "ppt" => super::markdown::ppt_to_markdown(path),
        "pdf" => extract_pdf_sync(path),
        ext if is_ocr_image_ext(ext) => {
            let text = ocr_image_file(path)?;
            Ok(format!("--- [Image OCR] ---\n{}", text.trim()))
        }
        "csv" => read_text_file(path, MAX_ENTRY_TEXT_BYTES),
        _ => read_text_file(path, MAX_FILE_SIZE),
    }
}

/// Extracts readable text/Markdown from document formats (.pdf, .docx, .xlsx, .pptx, .odt, .epub),
/// OCR images (.png, .jpg, .webp, .bmp, .tiff), or reads plain text files directly.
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
    let re_marker = Regex::new(r"^(?:---\s*\[(?:Page|Chapter)\s+(\d+)|##\s*Slide\s+(\d+))")
        .expect("static regex is valid");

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
                "end".to_string()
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
    super::markdown::docx_to_markdown(path)
}

pub(super) fn extract_odt(path: &Path) -> Result<String, String> {
    super::markdown::odt_to_markdown(path)
}

pub(super) fn extract_xlsx(path: &Path) -> Result<String, String> {
    super::markdown::xlsx_to_markdown(path)
}

pub(super) fn extract_pptx(path: &Path) -> Result<String, String> {
    super::markdown::pptx_to_markdown(path)
}

pub(super) fn extract_epub(path: &Path) -> Result<String, String> {
    super::markdown::epub_to_markdown(path).or_else(|_| extract_epub_by_filename(path))
}

/// Fallback for packages whose OPF/spine cannot be read: chapters in filename order.
fn extract_epub_by_filename(path: &Path) -> Result<String, String> {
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
