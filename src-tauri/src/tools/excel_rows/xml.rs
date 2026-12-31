//! The parts of a workbook: elements, shared strings, styles and cell references.

use quick_xml::events::{BytesStart, Event};
use std::collections::BTreeSet;

/// An element with its attributes and where it sits in the text.
#[derive(Clone)]
pub(super) struct Element {
    pub(super) attrs: Vec<(String, String)>,
    pub(super) start: usize,
    /// End of the opening tag.
    pub(super) open_end: usize,
    pub(super) end: usize,
}

impl Element {
    pub(super) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub(super) fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub(super) fn attributes(tag: &BytesStart<'_>) -> Vec<(String, String)> {
    tag.attributes()
        .flatten()
        .filter_map(|attr| {
            let value = attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()?;
            Some((attr.key.as_ref().to_string(), value.into_owned()))
        })
        .collect()
}

/// Every element with this local name, outermost only.
pub(super) fn elements(xml: &str, name: &str) -> Result<Vec<Element>, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut found = Vec::new();
    let mut open: Option<(Element, usize)> = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|e| format!("Invalid XML in the workbook: {e}"))?;
        let end = reader.buffer_position() as usize;
        let element = |tag: &BytesStart<'_>| Element {
            attrs: attributes(tag),
            start,
            open_end: end,
            end,
        };
        match event {
            Event::Start(tag) if local(tag.name().as_ref()) == name => match &mut open {
                Some((_, depth)) => *depth += 1,
                None => open = Some((element(&tag), 0)),
            },
            Event::Empty(tag) if open.is_none() && local(tag.name().as_ref()) == name => {
                found.push(element(&tag));
            }
            Event::End(tag) if local(tag.name().as_ref()) == name => match open.take() {
                Some((mut element, 0)) => {
                    element.end = end;
                    found.push(element);
                }
                Some((element, depth)) => open = Some((element, depth - 1)),
                None => {}
            },
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

/// The text inside every element with this local name.
pub(super) fn text_of(xml: &str, name: &str) -> Result<String, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut out, mut depth, mut phonetic) = (String::new(), 0usize, 0usize);
    loop {
        match reader
            .read_event()
            .map_err(|e| format!("Invalid XML in the workbook: {e}"))?
        {
            Event::Start(tag) if local(tag.name().as_ref()) == name => depth += 1,
            Event::End(tag) if local(tag.name().as_ref()) == name => depth -= 1,
            // How Japanese text is read aloud, beside the text itself.
            Event::Start(tag) if local(tag.name().as_ref()) == "rPh" => phonetic += 1,
            Event::End(tag) if local(tag.name().as_ref()) == "rPh" => phonetic -= 1,
            _ if phonetic > 0 => {}
            Event::Text(text) if depth > 0 => out.push_str(&text),
            Event::CData(text) if depth > 0 => out.push_str(&text),
            Event::GeneralRef(r) if depth > 0 => {
                if r.is_char_ref() {
                    if let Ok(Some(ch)) = r.resolve_char_ref() {
                        out.push(ch);
                    }
                } else {
                    out.push_str(match &*r {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

pub(super) fn shared_strings(xml: &str) -> Result<Vec<String>, String> {
    elements(xml, "si")?
        .iter()
        .map(|si| text_of(&xml[si.start..si.end], "t"))
        .map(|text| text.map(|t| super::super::docs::unescape_text(&t)))
        .collect()
}

/// The cell formats (indexes into `cellXfs`) that show a number as a date.
pub(super) fn date_styles(xml: &str) -> Result<BTreeSet<usize>, String> {
    let custom: BTreeSet<String> = elements(xml, "numFmt")?
        .iter()
        .filter(|f| super::super::docs::is_date_code(f.attr("formatCode").unwrap_or_default()))
        .filter_map(|f| f.attr("numFmtId").map(str::to_string))
        .collect();
    let Some(list) = elements(xml, "cellXfs")?.into_iter().next() else {
        return Ok(BTreeSet::new());
    };
    Ok(elements(&xml[list.start..list.end], "xf")?
        .iter()
        .enumerate()
        .filter(|(_, xf)| {
            let id = xf.attr("numFmtId").unwrap_or("0");
            matches!(id.parse::<u32>(), Ok(14..=22 | 45..=47)) || custom.contains(id)
        })
        .map(|(index, _)| index)
        .collect())
}

pub(super) fn resolve(folder: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let mut parts: Vec<&str> = folder.split('/').collect();
    for step in target.split('/') {
        match step {
            ".." => {
                parts.pop();
            }
            "." => {}
            other => parts.push(other),
        }
    }
    parts.join("/")
}

pub(super) fn sheet_part(book: &str, links: &str, wanted: &str) -> Result<String, String> {
    let sheets = elements(book, "sheet")?;
    let chosen = if wanted.is_empty() {
        sheets.first()
    } else {
        sheets.iter().find(|s| {
            s.attr("name")
                .is_some_and(|n| n.to_lowercase() == wanted.to_lowercase())
        })
    };
    let Some(chosen) = chosen else {
        let names: Vec<&str> = sheets.iter().filter_map(|s| s.attr("name")).collect();
        return Err(format!(
            "There is no sheet '{wanted}'. The workbook has: {}",
            names.join(", ")
        ));
    };
    let id = chosen
        .attrs
        .iter()
        .find(|(key, _)| local(key) == "id" && key.contains(':'))
        .map(|(_, value)| value.as_str())
        .ok_or("The sheet has no link to its data")?;
    elements(links, "Relationship")?
        .iter()
        .find(|r| r.attr("Id") == Some(id))
        .and_then(|r| r.attr("Target"))
        .map(|target| resolve("xl", target))
        .ok_or_else(|| "The sheet has no link to its data".to_string())
}

/// `B7` as column 1 (from 0) and row 7.
pub(super) fn cell_ref(text: &str) -> Option<(usize, usize)> {
    let letters: String = text.chars().take_while(char::is_ascii_alphabetic).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let column = letters.chars().fold(0usize, |n, c| {
        n * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1)
    });
    Some((column - 1, text[letters.len()..].parse().ok()?))
}

pub(super) fn column_letters(mut index: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.reverse();
    String::from_utf8_lossy(&letters).into_owned()
}

/// Text for a cell. What XML cannot hold goes as Excel writes it, `_x000B_`, and text that already
/// looks like that has its underscore escaped, or it would turn into another character.
pub(super) fn escape_cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (at, ch) in text.char_indices() {
        let looks_escaped = ch == '_'
            && text.as_bytes().get(at..at + 7).is_some_and(|code| {
                code[1] == b'x' && code[2..6].iter().all(u8::is_ascii_hexdigit) && code[6] == b'_'
            });
        match ch {
            '_' if looks_escaped => out.push_str("_x005F_"),
            c if (c < ' ' && !matches!(c, '\t' | '\n' | '\r'))
                || c == '\u{fffe}'
                || c == '\u{ffff}' =>
            {
                out.push_str(&format!("_x{:04X}_", c as u32));
            }
            c => out.push_str(&escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out
}

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' => out.push(ch),
            '\r' => out.push_str("&#13;"),
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}
