//! CommonMark (plus tables, strikethrough and task lists) to the report model.

use super::model::{
    inline_text, plain, safe_url, Align, Block, Doc, Inline, Inlines, ListItem, Style,
};
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};

/// Containers deeper than this are flattened so hostile input cannot nest without bound.
const MAX_NESTING: usize = 24;

struct ListBuild {
    ordered: bool,
    start: u64,
    items: Vec<ListItem>,
}

struct TableBuild {
    aligns: Vec<Align>,
    header: Vec<Inlines>,
    rows: Vec<Vec<Inlines>>,
    row: Vec<Inlines>,
}

pub(super) fn parse(markdown: &str) -> Doc {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let mut frames: Vec<Vec<Block>> = vec![Vec::new()];
    let mut lists: Vec<ListBuild> = Vec::new();
    let mut checks: Vec<Option<bool>> = Vec::new();
    let mut table: Option<TableBuild> = None;
    let mut inl: Inlines = Vec::new();
    let (mut bold, mut italic, mut strike) = (0usize, 0usize, 0usize);
    let mut links: Vec<Option<String>> = Vec::new();
    let mut code: Option<String> = None;
    let mut skipped = 0usize;
    let mut depth = 0usize;

    fn flush(frames: &mut [Vec<Block>], inl: &mut Inlines) {
        if inl.is_empty() {
            return;
        }
        let taken = std::mem::take(inl);
        if let Some(top) = frames.last_mut() {
            top.push(Block::Paragraph(taken));
        }
    }

    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => flush(&mut frames, &mut inl),
            Event::Start(Tag::Heading { .. }) => flush(&mut frames, &mut inl),
            Event::End(TagEnd::Heading(level)) => {
                let taken = std::mem::take(&mut inl);
                if let Some(top) = frames.last_mut() {
                    top.push(Block::Heading(level as u8, taken));
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut frames, &mut inl);
                if skipped > 0 || depth >= MAX_NESTING {
                    skipped += 1;
                } else {
                    depth += 1;
                    frames.push(Vec::new());
                }
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut frames, &mut inl);
                if skipped > 0 {
                    skipped -= 1;
                } else if frames.len() > 1 {
                    depth -= 1;
                    let inner = frames.pop().unwrap_or_default();
                    if let Some(top) = frames.last_mut() {
                        top.push(Block::Quote(inner));
                    }
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut frames, &mut inl);
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                if let (Some(text), Some(top)) = (code.take(), frames.last_mut()) {
                    top.push(Block::Code(text.trim_end_matches('\n').to_string()));
                }
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut frames, &mut inl);
                if skipped > 0 || depth >= MAX_NESTING {
                    skipped += 1;
                } else {
                    depth += 1;
                    lists.push(ListBuild {
                        ordered: start.is_some(),
                        start: start.unwrap_or(1),
                        items: Vec::new(),
                    });
                }
            }
            Event::End(TagEnd::List(_)) => {
                if skipped > 0 {
                    skipped -= 1;
                } else if let Some(list) = lists.pop() {
                    depth -= 1;
                    if let Some(top) = frames.last_mut() {
                        top.push(Block::List {
                            ordered: list.ordered,
                            start: list.start,
                            items: list.items,
                        });
                    }
                }
            }
            Event::Start(Tag::Item) => {
                flush(&mut frames, &mut inl);
                if skipped > 0 {
                    skipped += 1;
                } else {
                    frames.push(Vec::new());
                    checks.push(None);
                }
            }
            Event::End(TagEnd::Item) => {
                flush(&mut frames, &mut inl);
                if skipped > 0 {
                    skipped -= 1;
                } else if frames.len() > 1 {
                    let blocks = frames.pop().unwrap_or_default();
                    let checked = checks.pop().unwrap_or(None);
                    if let Some(list) = lists.last_mut() {
                        list.items.push(ListItem { checked, blocks });
                    }
                }
            }
            Event::TaskListMarker(done) => {
                if let Some(last) = checks.last_mut() {
                    *last = Some(done);
                }
            }
            Event::Start(Tag::Table(aligns)) => {
                flush(&mut frames, &mut inl);
                table = Some(TableBuild {
                    aligns: aligns
                        .iter()
                        .map(|a| match a {
                            Alignment::None => Align::None,
                            Alignment::Left => Align::Left,
                            Alignment::Center => Align::Center,
                            Alignment::Right => Align::Right,
                        })
                        .collect(),
                    header: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                });
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some(t) = table.as_mut() {
                    t.row.clear();
                }
            }
            Event::Start(Tag::TableCell) => inl.clear(),
            Event::End(TagEnd::TableCell) => {
                let cell = std::mem::take(&mut inl);
                if let Some(t) = table.as_mut() {
                    t.row.push(cell);
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(t) = table.as_mut() {
                    t.header = std::mem::take(&mut t.row);
                }
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(t) = table.as_mut() {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            Event::End(TagEnd::Table) => {
                if let (Some(t), Some(top)) = (table.take(), frames.last_mut()) {
                    top.push(Block::Table {
                        aligns: t.aligns,
                        header: t.header,
                        rows: t.rows,
                    });
                }
            }
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => strike += 1,
            Event::End(TagEnd::Strikethrough) => strike = strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => links.push(safe_url(&dest_url)),
            Event::End(TagEnd::Link) => {
                links.pop();
            }
            Event::Start(Tag::Image { .. }) => inl.push(plain("[image: ")),
            Event::End(TagEnd::Image) => inl.push(plain("]")),
            Event::Text(text) => {
                if let Some(buf) = code.as_mut() {
                    buf.push_str(&text);
                } else {
                    inl.push(Inline::Text {
                        text: text.into_string(),
                        style: Style {
                            bold: bold > 0,
                            italic: italic > 0,
                            strike: strike > 0,
                            code: false,
                        },
                        link: links.last().cloned().flatten(),
                    });
                }
            }
            Event::Code(text) => inl.push(Inline::Text {
                text: text.into_string(),
                style: Style {
                    bold: bold > 0,
                    italic: italic > 0,
                    strike: strike > 0,
                    code: true,
                },
                link: links.last().cloned().flatten(),
            }),
            // Raw HTML is never interpreted: it is shown as the text it is.
            Event::Html(text) | Event::InlineHtml(text) => {
                if let Some(buf) = code.as_mut() {
                    buf.push_str(&text);
                } else {
                    inl.push(plain(text.into_string()));
                }
            }
            Event::SoftBreak => inl.push(plain(" ")),
            Event::HardBreak => inl.push(Inline::Break),
            Event::Rule => {
                flush(&mut frames, &mut inl);
                if let Some(top) = frames.last_mut() {
                    top.push(Block::Rule);
                }
            }
            _ => {}
        }
    }
    flush(&mut frames, &mut inl);
    while frames.len() > 1 {
        let inner = frames.pop().unwrap_or_default();
        if let Some(top) = frames.last_mut() {
            top.extend(inner);
        }
    }
    let blocks = frames.pop().unwrap_or_default();
    let title = blocks.iter().find_map(|b| match b {
        Block::Heading(1, inl) => Some(inline_text(inl)),
        _ => None,
    });
    Doc { title, blocks }
}
