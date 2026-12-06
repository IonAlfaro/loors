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
const MAX_ARCHIVE_EXPANDED: u64 = 64 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_ENTRY_TEXT_BYTES: u64 = 16 * 1024 * 1024;

pub fn is_rich_document_ext(ext: &str) -> bool {
    matches!(ext, "pdf" | "docx" | "odt" | "xlsx" | "pptx" | "epub")
}

pub fn is_ocr_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tiff" | "tif"
    )
}

fn checked_archive(file: File) -> Result<ZipArchive<File>, String> {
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

fn read_bounded_limit(reader: impl Read, output: &mut String, limit: u64) -> std::io::Result<()> {
    reader.take(limit + 1).read_to_string(output)?;
    if output.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Document entry exceeds size limit",
        ));
    }
    Ok(())
}

fn read_bounded(reader: impl Read, output: &mut String) -> std::io::Result<()> {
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
                .map_err(|e| format!("Error leyendo archivo: {e}"))?;
            Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
        }
        _ => {
            let mut text = String::new();
            File::open(path)
                .and_then(|f| read_bounded(f, &mut text))
                .map_err(|e| format!("Error leyendo archivo: {e}"))?;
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
        .map_err(|e| format!("Error procesando documento: {e}"))?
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
        Regex::new(r"^(?:---\s*\[(?:P[áa]gina|Cap[íi]tulo)\s+(\d+)|##\s*Slide\s+(\d+))").unwrap();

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

fn decode_xml_entities(input: &str) -> String {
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

fn extract_docx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("No se pudo abrir DOCX: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut doc = archive
        .by_name("word/document.xml")
        .map_err(|_| "El DOCX no contiene word/document.xml".to_string())?;
    let mut xml = String::new();
    read_bounded_limit(&mut doc, &mut xml, MAX_ENTRY_TEXT_BYTES)
        .map_err(|e| format!("Error leyendo XML del DOCX: {e}"))?;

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

fn extract_odt(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("No se pudo abrir ODT: {e}"))?;
    let mut archive = checked_archive(file)?;
    let mut doc = archive
        .by_name("content.xml")
        .map_err(|_| "El ODT no contiene content.xml".to_string())?;
    let mut xml = String::new();
    read_bounded_limit(&mut doc, &mut xml, MAX_ENTRY_TEXT_BYTES)
        .map_err(|e| format!("Error leyendo content.xml de ODT: {e}"))?;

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

fn extract_xlsx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("No se pudo abrir XLSX: {e}"))?;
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
        return Err("No se encontraron hojas xl/worksheets/sheet*.xml en el XLSX.".to_string());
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

fn extract_pptx(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("No se pudo abrir PPTX: {e}"))?;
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

fn extract_epub(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("No se pudo abrir EPUB: {e}"))?;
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
                out.push_str(&format!("--- [Capítulo {chap_idx}] ---\n"));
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

fn clean_pdf_page_text(raw: &str) -> String {
    let mut out = Vec::new();
    let mut blank_run = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push("");
            }
        } else {
            blank_run = 0;
            out.push(trimmed);
        }
    }
    out.join("\n").trim().to_string()
}

fn encode_rgb_or_gray_bmp(width: u32, height: u32, channels: u8, pixels: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > 10_000 || height > 10_000 {
        return None;
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(channels as usize)?;
    if pixels.len() < expected_len {
        return None;
    }
    let row_raw = (width as usize).checked_mul(3)?;
    let row_stride = (row_raw + 3) & !3;
    let pixel_bytes = row_stride.checked_mul(height as usize)?;
    let file_size = 54usize.checked_add(pixel_bytes)?;
    let mut bmp = Vec::with_capacity(file_size);

    // BITMAPFILEHEADER (14 bytes)
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes) — negative height for top-down rows
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(width as i32).to_le_bytes());
    bmp.extend_from_slice(&(-(height as i32)).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&2835u32.to_le_bytes());
    bmp.extend_from_slice(&2835u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());

    let pad = row_stride - row_raw;
    for y in 0..height as usize {
        for x in 0..width as usize {
            let idx = (y * width as usize + x) * channels as usize;
            let (r, g, b) = if channels == 3 {
                (pixels[idx], pixels[idx + 1], pixels[idx + 2])
            } else {
                let v = pixels[idx];
                (v, v, v)
            };
            bmp.push(b);
            bmp.push(g);
            bmp.push(r);
        }
        bmp.extend(std::iter::repeat_n(0, pad));
    }
    Some(bmp)
}

fn stream_has_dct_filter(stream: &lopdf::Stream) -> bool {
    match stream.dict.get(b"Filter") {
        Ok(lopdf::Object::Name(n)) => n.as_slice() == b"DCTDecode",
        Ok(lopdf::Object::Array(arr)) => arr
            .iter()
            .any(|o| matches!(o, lopdf::Object::Name(n) if n.as_slice() == b"DCTDecode")),
        _ => false,
    }
}

fn resolve_xobject_dict(
    document: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Option<&lopdf::Dictionary> {
    let page_dict = document.get_dictionary(page_id).ok()?;
    let resources_obj = page_dict.get(b"Resources").ok()?;
    let resources_dict = match resources_obj {
        lopdf::Object::Dictionary(d) => d,
        lopdf::Object::Reference(id) => document.get_dictionary(*id).ok()?,
        _ => return None,
    };
    let xobj_obj = resources_dict.get(b"XObject").ok()?;
    match xobj_obj {
        lopdf::Object::Dictionary(d) => Some(d),
        lopdf::Object::Reference(id) => document.get_dictionary(*id).ok(),
        _ => None,
    }
}

fn ocr_pdf_page(
    document: &lopdf::Document,
    pdf_path: &Path,
    page_num: u32,
    page_id: lopdf::ObjectId,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(xobjects) = resolve_xobject_dict(document, page_id) {
        for (_name, obj) in xobjects.iter() {
            let Ok(id) = obj.as_reference() else {
                continue;
            };
            let Ok(lopdf::Object::Stream(stream)) = document.get_object(id) else {
                continue;
            };
            let is_image = matches!(
                stream.dict.get(b"Subtype"),
                Ok(lopdf::Object::Name(n)) if n.as_slice() == b"Image"
            );
            if !is_image {
                continue;
            }
            if stream_has_dct_filter(stream) {
                if let Ok(mut tmp) = tempfile::Builder::new().suffix(".jpg").tempfile() {
                    if tmp.write_all(&stream.content).is_ok() && tmp.flush().is_ok() {
                        if let Ok(txt) = ocr_image_file(tmp.path()) {
                            let t = txt.trim();
                            if !t.is_empty() {
                                parts.push(t.to_string());
                            }
                        }
                    }
                }
            } else if let Ok(raw_pixels) = stream.decompressed_content() {
                let width = stream
                    .dict
                    .get(b"Width")
                    .ok()
                    .and_then(|o| o.as_i64().ok())
                    .unwrap_or(0);
                let height = stream
                    .dict
                    .get(b"Height")
                    .ok()
                    .and_then(|o| o.as_i64().ok())
                    .unwrap_or(0);
                let bpc = stream
                    .dict
                    .get(b"BitsPerComponent")
                    .ok()
                    .and_then(|o| o.as_i64().ok())
                    .unwrap_or(8);
                let channels = match stream.dict.get(b"ColorSpace") {
                    Ok(lopdf::Object::Name(n)) if n.as_slice() == b"DeviceRGB" => 3u8,
                    Ok(lopdf::Object::Name(n)) if n.as_slice() == b"DeviceGray" => 1u8,
                    _ => 0u8,
                };
                if width > 0 && height > 0 && bpc == 8 && channels > 0 {
                    if let Some(bmp_bytes) =
                        encode_rgb_or_gray_bmp(width as u32, height as u32, channels, &raw_pixels)
                    {
                        if let Ok(mut tmp) = tempfile::Builder::new().suffix(".bmp").tempfile() {
                            if tmp.write_all(&bmp_bytes).is_ok() && tmp.flush().is_ok() {
                                if let Ok(txt) = ocr_image_file(tmp.path()) {
                                    let t = txt.trim();
                                    if !t.is_empty() {
                                        parts.push(t.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !parts.is_empty() {
        return Some(parts.join("\n"));
    }

    // Fallback: render page via `pdftoppm` if installed on PATH
    if let Ok(temp_dir) = tempfile::tempdir() {
        let prefix = temp_dir.path().join("page");
        let mut cmd = std::process::Command::new("pdftoppm");
        cmd.args([
            "-png",
            "-r",
            "200",
            "-f",
            &page_num.to_string(),
            "-l",
            &page_num.to_string(),
        ])
        .arg(pdf_path)
        .arg(&prefix);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(status) = cmd.status() {
            if status.success() {
                if let Ok(entries) = fs::read_dir(temp_dir.path()) {
                    let mut imgs: Vec<_> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
                        .collect();
                    imgs.sort();
                    for img in imgs {
                        if let Ok(txt) = ocr_image_file(&img) {
                            let t = txt.trim();
                            if !t.is_empty() {
                                parts.push(t.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Runs local OCR on an image file using Tesseract CLI (if installed) or OS-native OCR
/// (Windows.Media.Ocr WinRT on Windows, Vision framework on macOS).
pub fn ocr_image_file(image_path: &Path) -> Result<String, String> {
    if crate::tools::commands::isolated_tools_required() {
        return Err("OCR externo deshabilitado en modo aislado.".into());
    }
    let canon = image_path
        .canonicalize()
        .map_err(|e| format!("No se pudo acceder a la imagen para OCR: {e}"))?;
    if !canon.is_file() {
        return Err("The image path for OCR is not a valid file.".into());
    }

    // 1. Try tesseract CLI if installed on PATH
    for lang_args in [
        &["stdout", "--oem", "1", "-l", "spa+eng"][..],
        &["stdout", "--oem", "1"][..],
    ] {
        let mut cmd = std::process::Command::new("tesseract");
        cmd.arg(&canon).args(lang_args);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !text.is_empty() {
                    return Ok(text);
                }
            }
        }
    }

    // 2. Native Windows 10/11 OCR via WinRT (zero external install required)
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const WINRT_OCR_SCRIPT: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await-WinRt($op, $type) {
  $m = $asTaskGeneric.MakeGenericMethod($type)
  $t = $m.Invoke($null, @($op))
  if (-not $t.Wait(20000)) { throw "OCR timed out" }
  return $t.Result
}
$file = Await-WinRt ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:LOORS_OCR_IMAGE_PATH)) ([Windows.Storage.StorageFile])
$stream = Await-WinRt ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await-WinRt ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await-WinRt ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) { exit 2 }
$res = Await-WinRt ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
foreach ($line in $res.Lines) { Write-Output $line.Text }
"#;
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WINRT_OCR_SCRIPT,
        ])
        .env("LOORS_OCR_IMAGE_PATH", &canon)
        .creation_flags(0x0800_0000);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !text.is_empty() {
                    return Ok(text);
                }
            }
        }
    }

    // 3. Native macOS Vision OCR via swift
    #[cfg(target_os = "macos")]
    {
        const MAC_VISION_SCRIPT: &str = r#"
import Foundation
import Vision
import AppKit
guard let p = ProcessInfo.processInfo.environment["LOORS_OCR_IMAGE_PATH"],
      let img = NSImage(contentsOfFile: p),
      let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { exit(1) }
let req = VNRecognizeTextRequest()
req.recognitionLevel = .accurate
let handler = VNImageRequestHandler(cgImage: cg, options: [:])
try handler.perform([req])
for obs in req.results ?? [] {
    if let top = obs.topCandidates(1).first { print(top.string) }
}
"#;
        if let Ok(out) = std::process::Command::new("/usr/bin/swift")
            .args(["-e", MAC_VISION_SCRIPT])
            .env("LOORS_OCR_IMAGE_PATH", &canon)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !text.is_empty() {
                    return Ok(text);
                }
            }
        }
    }

    Err("No se pudo extraer texto por OCR (instala Tesseract OCR o usa una imagen legible).".into())
}

fn extract_pdf_sync(path: &Path) -> Result<String, String> {
    let document = lopdf::Document::load(path)
        .map_err(|error| format!("No se pudo procesar el PDF: {error}"))?;
    let pages = document.get_pages();
    if pages.is_empty() {
        return Err("The PDF contains no pages.".into());
    }

    let isolated = crate::tools::commands::isolated_tools_required();
    let mut out = String::new();
    let mut ocr_pages_used = 0usize;

    for (page_num, &page_id) in &pages {
        let raw_page = document.extract_text(&[*page_num]).unwrap_or_default();
        let cleaned = clean_pdf_page_text(&raw_page);
        let alpha_count = cleaned.chars().filter(|c| c.is_alphanumeric()).count();

        if alpha_count >= 10 {
            out.push_str(&format!("--- [Página {page_num}] ---\n{cleaned}\n\n"));
        } else if !isolated && ocr_pages_used < 40 {
            ocr_pages_used += 1;
            if let Some(ocr_txt) = ocr_pdf_page(&document, path, *page_num, page_id) {
                let t = ocr_txt.trim();
                if !t.is_empty() {
                    out.push_str(&format!("--- [Página {page_num} · OCR] ---\n{t}\n\n"));
                    continue;
                }
            }
            if !cleaned.is_empty() {
                out.push_str(&format!("--- [Página {page_num}] ---\n{cleaned}\n\n"));
            }
        } else if !cleaned.is_empty() {
            out.push_str(&format!("--- [Página {page_num}] ---\n{cleaned}\n\n"));
        }
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err(
            "The PDF contains no extractable text and no text could be recognized by OCR.".into(),
        );
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn lcs_diff_range(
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

fn compute_line_diff_ops<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<DiffOp> {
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

fn nearest_section_hint(lines: &[&str], up_to_line: usize) -> Option<String> {
    static HEADING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:---\s*\[(?:P[áa]gina|Cap[íi]tulo)[^\]]+\]\s*---|#{1,4}\s+.+|(?:art[íi]culo|cl[áa]usula|cap[íi]tulo|secci[óo]n|anexo|t[íi]tulo|disposici[óo]n|section|article|clause|chapter)\s+[0-9IVXLCDMivxlcdmªº.\-]+.*)",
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
        diff_body = format!("{}\n... [redline truncado a 24KB]", &diff_body[..end]);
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
        return Err("Debes indicar ambas rutas (path_a y path_b) para comparar documentos.".into());
    }
    let abs_a = crate::tools::resolve_safe_path(workspace, a_trim)?;
    let abs_b = crate::tools::resolve_safe_path(workspace, b_trim)?;
    if !abs_a.is_file() {
        return Err(format!(
            "El documento base '{a_trim}' no existe o no es un archivo."
        ));
    }
    if !abs_b.is_file() {
        return Err(format!(
            "El documento revisado '{b_trim}' no existe o no es un archivo."
        ));
    }
    let text_a = read_document_or_text(&abs_a)
        .await
        .map_err(|e| format!("Error leyendo '{a_trim}': {e}"))?;
    let text_b = read_document_or_text(&abs_b)
        .await
        .map_err(|e| format!("Error leyendo '{b_trim}': {e}"))?;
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
    let re_meta = Regex::new(r#"(?is)<meta\b[^>]*>"#).unwrap();
    let re_prop = Regex::new(r#"(?is)\b(?:property|name)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap();
    let re_content = Regex::new(r#"(?is)\bcontent\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap();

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
        let re_ld_date = Regex::new(r#""datePublished"\s*:\s*"([^"]{8,40})""#).unwrap();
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
    .unwrap();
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
        format!(
            "[Metadatos e imágenes de la página]\n{}\n\n",
            lines.join("\n")
        )
    }
}

/// Converts HTML to clean Markdown preserving `<a href="...">text</a>` links
/// (decoding DuckDuckGo `uddg=` redirect links) and basic paragraph structure.
pub fn html_to_clean_markdown(html: &str) -> String {
    // Drop script, style, svg, noscript blocks cleanly
    let re_noise =
        Regex::new(r"(?is)<(script|style|svg|noscript)\b[^>]*>.*?</(script|style|svg|noscript)>")
            .unwrap();
    let no_noise = re_noise.replace_all(html, " ");

    // Convert <a href="URL">TEXT</a> -> [TEXT](URL)
    let re_link =
        Regex::new(r#"(?is)<a\b[^>]*\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')[^>]*>(.*?)</a>"#).unwrap();
    let re_tags = Regex::new(r"<[^>]+>").unwrap();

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
        Regex::new(r"(?i)</?(p|div|li|tr|h[1-6]|br|section|article|blockquote)\b[^>]*>").unwrap();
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

fn normalize_search_href(href: &str) -> String {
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

fn percent_decode(input: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn html_to_markdown_keeps_links_and_decodes_ddg_uddg() {
        let html = r#"<div><a class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ftienda.es%2Fcafetera&amp;rut=1">Cafetera Express 89 EUR</a></div>"#;
        let md = html_to_clean_markdown(html);
        assert!(md.contains("[Cafetera Express 89 EUR](https://tienda.es/cafetera)"));
    }

    #[test]
    fn extracts_og_image_and_published_date_from_html() {
        let html = r#"<html><head>
            <meta property="article:published_time" content="2026-11-25T08:00:00Z" />
            <meta property="og:image" content="https://cdn.example.com/news/tiangong.jpg" />
        </head><body><img src="https://cdn.example.com/photo/crew.webp" /></body></html>"#;
        let meta = extract_html_page_meta(html);
        assert!(meta.contains("2026-11-25T08:00:00Z"));
        assert!(meta.contains("https://cdn.example.com/news/tiangong.jpg"));
        assert!(meta.contains("https://cdn.example.com/photo/crew.webp"));
    }

    #[tokio::test]
    async fn extracts_docx_xml_paragraphs() {
        let p = std::env::temp_dir().join(format!(
            "loors-docx-test-{}.docx",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        {
            let f = File::create(&p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("word/document.xml", opts).unwrap();
            zw.write_all(
                br#"<w:document><w:body><w:p><w:r><w:t>Contrato Alfa</w:t></w:r></w:p><w:p><w:r><w:t>Importe: 500 &amp; IVA</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let text = read_document_or_text(&p).await.unwrap();
        assert_eq!(
            decode_xml_entities("Cl&#225;usula &#xF1; &amp;lt;"),
            "Cláusula ñ &lt;"
        );
        assert!(text.contains("Contrato Alfa"));
        assert!(text.contains("Importe: 500 & IVA"));
        let _ = fs::remove_file(&p);
    }

    #[tokio::test]
    async fn pdf_extraction_emits_page_markers_and_slices_pages() {
        use lopdf::{Document, Object, Stream};
        let p = std::env::temp_dir().join(format!(
            "loors-pdf-pages-{}.pdf",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Font".to_vec())),
            ("Subtype", Object::Name(b"Type1".to_vec())),
            ("BaseFont", Object::Name(b"Helvetica".to_vec())),
        ]));
        let mut res_font = lopdf::Dictionary::new();
        res_font.set("F1", font_id);
        let mut resources = lopdf::Dictionary::new();
        resources.set("Font", res_font);
        let res_id = doc.add_object(resources);

        let c1_id = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 720 Td (Clausula Primera del Contrato) Tj ET".to_vec(),
        ));
        let c2_id = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 720 Td (Clausula Segunda de Rescision) Tj ET".to_vec(),
        ));

        let p1_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Page".to_vec())),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
            ),
            ("Resources", Object::Reference(res_id)),
            ("Contents", Object::Reference(c1_id)),
        ]));
        let p2_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Page".to_vec())),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
            ),
            ("Resources", Object::Reference(res_id)),
            ("Contents", Object::Reference(c2_id)),
        ]));
        doc.objects.insert(
            pages_id,
            Object::Dictionary(lopdf::Dictionary::from_iter(vec![
                ("Type", Object::Name(b"Pages".to_vec())),
                (
                    "Kids",
                    Object::Array(vec![Object::Reference(p1_id), Object::Reference(p2_id)]),
                ),
                ("Count", Object::Integer(2)),
            ])),
        );
        let cat_id = doc.add_object(lopdf::Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Catalog".to_vec())),
            ("Pages", Object::Reference(pages_id)),
        ]));
        doc.trailer.set("Root", cat_id);
        doc.save(&p).unwrap();

        let text = read_document_or_text(&p).await.unwrap();
        assert!(text.contains("--- [Página 1] ---"), "got: {text}");
        assert!(text.contains("Clausula Primera"), "got: {text}");
        assert!(text.contains("--- [Página 2] ---"), "got: {text}");
        assert!(text.contains("Clausula Segunda"), "got: {text}");

        let p2_only = slice_document_pages(&text, Some(2), Some(2));
        assert!(!p2_only.contains("Clausula Primera"));
        assert!(p2_only.contains("Clausula Segunda"));

        let _ = fs::remove_file(&p);
    }

    #[tokio::test]
    async fn compare_documents_produces_multi_hunk_redline_across_docx_or_text() {
        let dir = tempfile::tempdir().unwrap();
        let make_docx = |name: &str, paragraphs: &[&str]| {
            let f = File::create(dir.path().join(name)).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("word/document.xml", opts).unwrap();
            let mut xml = String::from("<w:document><w:body>");
            for p in paragraphs {
                xml.push_str(&format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"));
            }
            xml.push_str("</w:body></w:document>");
            zw.write_all(xml.as_bytes()).unwrap();
            zw.finish().unwrap();
        };

        let mut a_lines = vec![
            "Clausula 1. Objeto del contrato.",
            "Plazo de entrega: 30 dias.",
        ];
        let mut b_lines = vec![
            "Clausula 1. Objeto del contrato.",
            "Plazo de entrega: 15 dias.",
        ];
        for i in 1..=25 {
            let s = Box::leak(format!("Clausula intermedia {i} sin cambios.").into_boxed_str());
            a_lines.push(s);
            b_lines.push(s);
        }
        a_lines.push("Clausula 12. Penalizacion por demora.");
        a_lines.push("Importe maximo: 1000 EUR.");
        b_lines.push("Clausula 12. Penalizacion por demora.");
        b_lines.push("Importe maximo: 5000 EUR.");

        make_docx("v1.docx", &a_lines);
        make_docx("v2.docx", &b_lines);

        let diff =
            compare_documents_in_workspace(dir.path().to_str().unwrap(), "v1.docx", "v2.docx", 2)
                .await
                .unwrap();

        assert!(
            diff.contains("+2 lines added, -2 lines removed in 2 change block(s)"),
            "got: {diff}"
        );
        assert!(diff.contains("- Plazo de entrega: 30 dias."), "got: {diff}");
        assert!(diff.contains("+ Plazo de entrega: 15 dias."), "got: {diff}");
        assert!(diff.contains("Clausula 12"), "got: {diff}");
        assert!(diff.contains("+ Importe maximo: 5000 EUR."), "got: {diff}");
    }
}
