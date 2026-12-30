//! Text of a PDF, with OCR for the pages that are images.

use std::fs::{self};
use std::io::Write;
use std::path::Path;

pub(super) fn clean_pdf_page_text(raw: &str) -> String {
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
    expand_ligatures(out.join("\n").trim())
}

/// PDF fonts often store "fi", "fl"... as one ligature character, so a search for the plain word
/// would miss it. Some platforms' text extraction keeps the ligature: spell it out.
fn expand_ligatures(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
#[test]
fn pdf_ligatures_are_spelled_out() {
    assert_eq!(
        clean_pdf_page_text("in\u{FB01}nitely o\u{FB03}ce \u{FB02}ow"),
        "infinitely office flow"
    );
}

pub(super) fn encode_rgb_or_gray_bmp(
    width: u32,
    height: u32,
    channels: u8,
    pixels: &[u8],
) -> Option<Vec<u8>> {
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

pub(super) fn stream_has_dct_filter(stream: &lopdf::Stream) -> bool {
    match stream.dict.get(b"Filter") {
        Ok(lopdf::Object::Name(n)) => n.as_slice() == b"DCTDecode",
        Ok(lopdf::Object::Array(arr)) => arr
            .iter()
            .any(|o| matches!(o, lopdf::Object::Name(n) if n.as_slice() == b"DCTDecode")),
        _ => false,
    }
}

pub(super) fn resolve_xobject_dict(
    document: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Option<&lopdf::Dictionary> {
    // A page without its own resources takes those of the group of pages it is in.
    let mut dict = document.get_dictionary(page_id).ok()?;
    let mut levels = 0;
    let resources_obj = loop {
        if let Ok(found) = dict.get(b"Resources") {
            break found;
        }
        levels += 1;
        if levels > 16 {
            return None;
        }
        dict = document
            .get_dictionary(dict.get(b"Parent").ok()?.as_reference().ok()?)
            .ok()?;
    };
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

pub(super) fn ocr_pdf_page(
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
        let mut cmd = crate::host_env::host(std::process::Command::new("pdftoppm"));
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
        return Err("External OCR is disabled in isolated mode.".into());
    }
    let canon = image_path
        .canonicalize()
        .map_err(|e| format!("Could not access the image for OCR: {e}"))?;
    if !canon.is_file() {
        return Err("The image path for OCR is not a valid file.".into());
    }

    // 1. Try tesseract CLI if installed on PATH
    for lang_args in [
        &["stdout", "--oem", "1", "-l", "spa+eng"][..],
        &["stdout", "--oem", "1"][..],
    ] {
        let mut cmd = crate::host_env::host(std::process::Command::new("tesseract"));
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
        let mut cmd = crate::host_env::host(std::process::Command::new("powershell.exe"));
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
        if let Ok(out) = crate::host_env::host(std::process::Command::new("/usr/bin/swift"))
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

    Err("Could not extract text by OCR (install Tesseract OCR or use a legible image).".into())
}

pub(super) fn extract_pdf_sync(path: &Path) -> Result<String, String> {
    let document = lopdf::Document::load(path)
        .map_err(|error| format!("Could not process the PDF: {error}"))?;
    let pages = document.get_pages();
    if pages.is_empty() {
        return Err("The PDF contains no pages.".into());
    }

    let isolated = crate::tools::commands::isolated_tools_required();
    let mut out = String::new();
    let mut ocr_pages_used = 0usize;

    for (page_num, &page_id) in &pages {
        let raw_page = document.extract_text(&[*page_num]).unwrap_or_default();
        let mut cleaned = clean_pdf_page_text(&raw_page);
        // Tables and forms: keep the layout when the positions explain (almost) all the text.
        if let Some(layout) = super::pdf_layout::page_markdown(&document, page_id) {
            let layout = clean_pdf_page_text(&layout);
            let count = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).count();
            if count(&layout) * 10 >= count(&cleaned) * 8 && layout.contains("| --- |") {
                cleaned = layout;
            }
        }
        let alpha_count = cleaned.chars().filter(|c| c.is_alphanumeric()).count();

        if alpha_count >= 10 {
            out.push_str(&format!("--- [Page {page_num}] ---\n{cleaned}\n\n"));
        } else if !isolated && ocr_pages_used < 40 {
            ocr_pages_used += 1;
            if let Some(ocr_txt) = ocr_pdf_page(&document, path, *page_num, page_id) {
                let t = ocr_txt.trim();
                if !t.is_empty() {
                    out.push_str(&format!("--- [Page {page_num} · OCR] ---\n{t}\n\n"));
                    continue;
                }
            }
            if !cleaned.is_empty() {
                out.push_str(&format!("--- [Page {page_num}] ---\n{cleaned}\n\n"));
            }
        } else if !cleaned.is_empty() {
            out.push_str(&format!("--- [Page {page_num}] ---\n{cleaned}\n\n"));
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
pub(super) enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}
