//! Word and PDF reports. The agent can send either Markdown (preferred: headings, lists, bold,
//! links, tables and code come for free) or the older structured `{title, sections}` object;
//! both become one document model that the Word and PDF writers render.

mod html;
mod markdown;
mod model;
mod pdf;
#[cfg(test)]
mod tests;
mod word;

use model::{plain, Align, Block, Doc, Inline, Inlines};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;
use tempfile::NamedTempFile;

const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Report {
    title: String,
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    #[serde(default)]
    heading: String,
    #[serde(default)]
    paragraphs: Vec<String>,
    #[serde(default)]
    table: Option<Table>,
}

#[derive(Deserialize)]
struct Table {
    headers: Vec<Value>,
    rows: Vec<Vec<Value>>,
}

fn text_inlines(text: &str) -> Inlines {
    let mut out = Vec::new();
    for (index, line) in text.replace("\r\n", "\n").split('\n').enumerate() {
        if index > 0 {
            out.push(Inline::Break);
        }
        out.push(plain(line));
    }
    out
}

/// A cell as text. Models write amounts as numbers as often as in quotes.
fn cell_inlines(cell: &Value) -> Inlines {
    match cell {
        Value::Null => text_inlines(""),
        Value::String(text) => text_inlines(text),
        other => text_inlines(&other.to_string()),
    }
}

fn structured_doc(content: Value) -> Result<Doc, String> {
    let report: Report =
        serde_json::from_value(content).map_err(|error| format!("Invalid report JSON: {error}"))?;
    let mut blocks = vec![Block::Title(text_inlines(&report.title))];
    for section in &report.sections {
        if let Some(table) = &section.table {
            if table.headers.is_empty()
                || table
                    .rows
                    .iter()
                    .any(|row| row.len() != table.headers.len())
            {
                return Err("Each table needs headers and rows of the same width.".into());
            }
        }
        if !section.heading.is_empty() {
            blocks.push(Block::Heading(2, text_inlines(&section.heading)));
        }
        for paragraph in &section.paragraphs {
            blocks.push(Block::Paragraph(text_inlines(paragraph)));
        }
        if let Some(table) = &section.table {
            blocks.push(Block::Table {
                aligns: vec![Align::None; table.headers.len()],
                header: table.headers.iter().map(cell_inlines).collect(),
                rows: table
                    .rows
                    .iter()
                    .map(|row| row.iter().map(cell_inlines).collect())
                    .collect(),
            });
        }
    }
    Ok(Doc {
        title: Some(report.title),
        blocks,
    })
}

/// Creates a Word or PDF report from the structured `{title, sections}` content.
pub(crate) async fn create_report(
    workspace: &str,
    path: &str,
    format: &str,
    content: Value,
) -> Result<String, String> {
    check_extension(path, format)?;
    write_doc(workspace, path, format, structured_doc(content)?).await
}

/// Creates a Word or PDF report from Markdown.
pub(crate) async fn create_report_from_markdown(
    workspace: &str,
    path: &str,
    format: &str,
    markdown: &str,
) -> Result<String, String> {
    check_extension(path, format)?;
    if markdown.trim().is_empty() {
        return Err("The Markdown content is empty.".into());
    }
    if markdown.len() > MAX_MARKDOWN_BYTES {
        return Err("The Markdown content is larger than 4 MiB.".into());
    }
    write_doc(workspace, path, format, markdown::parse(markdown)).await
}

fn check_extension(path: &str, format: &str) -> Result<(), String> {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(format))
    {
        Ok(())
    } else {
        Err(format!("The output path must end in .{format}."))
    }
}

async fn write_doc(workspace: &str, path: &str, format: &str, doc: Doc) -> Result<String, String> {
    let target = super::resolve_safe_path(workspace, path)?;
    let parent = target
        .parent()
        .ok_or("The path needs a parent directory.")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create the destination folder: {error}"))?;
    let mut staged = NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    match format {
        "docx" => {
            staged = tokio::task::spawn_blocking(move || {
                word::write_word(staged.as_file_mut(), &doc)?;
                Ok::<_, std::io::Error>(staged)
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("Could not generate Word: {error}"))?;
        }
        "pdf" => pdf::write_pdf(&mut staged, &html::render(&doc)).await?,
        _ => return Err(format!("Unsupported report format: {format}.")),
    }
    staged
        .persist_noclobber(&target)
        .map_err(|error| format!("Could not save the report: {}", error.error))?;
    Ok(path.to_owned())
}

fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {
                escaped.push('\u{fffd}')
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Escaping for XML attribute values.
fn attr_escape(text: &str) -> String {
    escape(text).replace('"', "&quot;")
}
