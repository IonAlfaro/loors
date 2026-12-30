//! EPUB to Markdown: metadata plus chapters in spine order.

use super::{open_archive, read_entry, read_xml, resolve_part};
use std::collections::HashMap;
use std::path::Path;

/// Reads metadata and chapters in spine (reading) order. Errors if the package is unusable so
/// callers can fall back to a filename-ordered scan.
pub(crate) fn epub_to_markdown(path: &Path) -> Result<String, String> {
    let mut archive = open_archive(path, "EPUB")?;
    let container =
        read_xml(&mut archive, "META-INF/container.xml").ok_or("EPUB without container.xml")?;
    let mut rootfiles = Vec::new();
    container.descendants("rootfile", &mut rootfiles);
    let opf_path = rootfiles
        .iter()
        .find_map(|r| r.attr("full-path"))
        .ok_or("EPUB without an OPF package")?
        .to_string();
    let opf = read_xml(&mut archive, &opf_path).ok_or("EPUB package could not be read")?;

    let mut meta_lines = Vec::new();
    if let Some(meta) = opf.child("metadata") {
        for (tag, label) in [
            ("title", "Title"),
            ("creator", "Authors"),
            ("language", "Language"),
            ("publisher", "Publisher"),
            ("date", "Date"),
            ("description", "Description"),
            ("identifier", "Identifier"),
        ] {
            let values: Vec<String> = meta
                .children()
                .filter(|c| c.name == tag)
                .map(|c| c.text().split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|v| !v.is_empty())
                .collect();
            if !values.is_empty() {
                meta_lines.push(format!("**{label}:** {}", values.join(", ")));
            }
        }
    }

    let mut manifest: HashMap<String, (String, bool)> = HashMap::new();
    if let Some(m) = opf.child("manifest") {
        for item in m.children().filter(|c| c.name == "item") {
            if let (Some(id), Some(href)) = (item.attr("id"), item.attr("href")) {
                let is_nav = item
                    .attr("properties")
                    .is_some_and(|p| p.split_whitespace().any(|x| x == "nav"));
                manifest.insert(id.to_string(), (href.to_string(), is_nav));
            }
        }
    }
    let mut chapters = Vec::new();
    if let Some(spine) = opf.child("spine") {
        for itemref in spine.children().filter(|c| c.name == "itemref") {
            let Some((href, is_nav)) = itemref.attr("idref").and_then(|id| manifest.get(id)) else {
                continue;
            };
            if *is_nav {
                continue;
            }
            let decoded = percent_decode(href);
            let candidates = [
                resolve_part(&opf_path, &decoded),
                resolve_part(&opf_path, href),
            ];
            if let Some(found) = candidates
                .iter()
                .find(|c| archive.by_name(c.as_str()).is_ok())
            {
                chapters.push(found.clone());
            }
        }
    }
    if chapters.is_empty() {
        return Err("EPUB spine is empty".into());
    }

    let mut out = String::new();
    if !meta_lines.is_empty() {
        out.push_str(&meta_lines.join("\n"));
        out.push_str("\n\n");
    }
    let mut n = 0usize;
    for part in chapters {
        let Some(raw) = read_entry(&mut archive, &part) else {
            continue;
        };
        let md = crate::tools::docs::html_to_clean_markdown(&raw);
        if md.trim().is_empty() {
            continue;
        }
        n += 1;
        out.push_str(&format!("--- [Chapter {n}] ---\n{}\n\n", md.trim()));
        if out.len() > 4 * 1024 * 1024 {
            break;
        }
    }
    Ok(out.trim().to_string())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // Counted in bytes: what follows a stray `%` can be half a letter.
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
#[test]
fn a_stray_percent_before_an_accent_is_kept() {
    assert_eq!(percent_decode("100%é.xhtml"), "100%é.xhtml");
    assert_eq!(
        percent_decode("cap%C3%ADtulo%201.xhtml"),
        "capítulo 1.xhtml"
    );
}
