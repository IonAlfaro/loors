//! HTML rendering of the report model, printed to PDF by the system browser.

use super::escape;
use super::model::{Align, Block, Doc, Inline};
use std::fmt::Write as _;

const MAX_DEPTH: usize = 40;

const HEAD: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'"><style>
@page { size: A4; margin: 20mm; }
body { font: 11pt/1.5 system-ui, -apple-system, "Segoe UI", sans-serif; color: #172333; overflow-wrap: anywhere; }
h1, h2, h3, h4, h5, h6 { break-after: avoid; line-height: 1.25; color: #1f3a5f; }
h1 { font-size: 22pt; } h2 { font-size: 15pt; margin-top: 1.4em; } h3 { font-size: 13pt; margin-top: 1.2em; }
h4, h5, h6 { font-size: 11.5pt; margin-top: 1em; }
.title { font-size: 25pt; font-weight: 700; margin: 0 0 .6em; color: #1f3a5f; }
p { margin: 0 0 .7em; white-space: pre-wrap; }
ul, ol { margin: 0 0 .8em; padding-left: 1.6em; } li { margin: .15em 0; } li > p { margin: 0 0 .3em; }
li.task { list-style: none; margin-left: -1.2em; } li.task > p:first-child { display: inline; }
a { color: #0563c1; }
code { font: 9.5pt Consolas, "Cascadia Mono", monospace; background: #f1f5f9; padding: 1px 4px; border-radius: 3px; }
pre { background: #f1f5f9; padding: 10px 12px; border-radius: 4px; white-space: pre-wrap; break-inside: avoid; margin: 0 0 1em; }
pre code { background: none; padding: 0; }
blockquote { margin: 0 0 .9em; padding: 0 0 0 14px; border-left: 3px solid #a0aec0; color: #4a5568; font-style: italic; }
hr { border: 0; border-top: 1px solid #cbd5e1; margin: 1.2em 0; }
table { width: 100%; table-layout: auto; border-collapse: collapse; margin: 1em 0; break-inside: auto; }
th, td { border: 1px solid #b5c4d4; padding: 6px; text-align: left; vertical-align: top; white-space: pre-wrap; }
th { background: #e8eef5; }
tr { break-inside: avoid; }
thead { display: table-header-group; }
</style></head><body>"#;

fn inlines(html: &mut String, items: &[Inline]) {
    for item in items {
        match item {
            Inline::Break => html.push_str("<br>"),
            Inline::Text { text, style, link } => {
                let mut open = String::new();
                let mut close = String::new();
                if let Some(url) = link {
                    let _ = write!(open, r#"<a href="{}">"#, escape(url).replace('"', "&quot;"));
                    close.insert_str(0, "</a>");
                }
                for (on, tag) in [
                    (style.strike, "s"),
                    (style.italic, "em"),
                    (style.bold, "strong"),
                    (style.code, "code"),
                ] {
                    if on {
                        let _ = write!(open, "<{tag}>");
                        close.insert_str(0, &format!("</{tag}>"));
                    }
                }
                let _ = write!(html, "{open}{}{close}", escape(text));
            }
        }
    }
}

fn blocks(html: &mut String, list: &[Block], depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for block in list {
        match block {
            Block::Title(inl) => {
                html.push_str(r#"<p class="title">"#);
                inlines(html, inl);
                html.push_str("</p>");
            }
            Block::Heading(level, inl) => {
                let level = (*level).clamp(1, 6);
                let _ = write!(html, "<h{level}>");
                inlines(html, inl);
                let _ = write!(html, "</h{level}>");
            }
            Block::Paragraph(inl) => {
                html.push_str("<p>");
                inlines(html, inl);
                html.push_str("</p>");
            }
            Block::Quote(inner) => {
                html.push_str("<blockquote>");
                blocks(html, inner, depth + 1);
                html.push_str("</blockquote>");
            }
            Block::Rule => html.push_str("<hr>"),
            Block::Code(code) => {
                let _ = write!(html, "<pre><code>{}</code></pre>", escape(code));
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                if *ordered {
                    let _ = write!(html, r#"<ol start="{start}">"#);
                } else {
                    html.push_str("<ul>");
                }
                for item in items {
                    match item.checked {
                        Some(done) => {
                            let _ = write!(
                                html,
                                r#"<li class="task">{} "#,
                                if done { "\u{2611}" } else { "\u{2610}" }
                            );
                        }
                        None => html.push_str("<li>"),
                    }
                    blocks(html, &item.blocks, depth + 1);
                    html.push_str("</li>");
                }
                html.push_str(if *ordered { "</ol>" } else { "</ul>" });
            }
            Block::Table {
                aligns,
                header,
                rows,
            } => {
                let style = |column: usize| match aligns.get(column).copied().unwrap_or(Align::None)
                {
                    Align::Center => r#" style="text-align:center""#,
                    Align::Right => r#" style="text-align:right""#,
                    _ => "",
                };
                html.push_str("<table><thead><tr>");
                for (column, cell) in header.iter().enumerate() {
                    let _ = write!(html, "<th{}>", style(column));
                    inlines(html, cell);
                    html.push_str("</th>");
                }
                html.push_str("</tr></thead><tbody>");
                for row in rows {
                    html.push_str("<tr>");
                    for (column, cell) in row.iter().enumerate() {
                        let _ = write!(html, "<td{}>", style(column));
                        inlines(html, cell);
                        html.push_str("</td>");
                    }
                    html.push_str("</tr>");
                }
                html.push_str("</tbody></table>");
            }
        }
    }
}

pub(super) fn render(doc: &Doc) -> String {
    let mut html = String::from(HEAD);
    blocks(&mut html, &doc.blocks, 0);
    html.push_str("</body></html>");
    html
}
