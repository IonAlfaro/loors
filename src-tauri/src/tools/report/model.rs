//! Document model shared by the Markdown parser and the Word / HTML writers.

#[derive(Clone, Default, PartialEq)]
pub(super) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

#[derive(Clone)]
pub(super) enum Inline {
    Text {
        text: String,
        style: Style,
        link: Option<String>,
    },
    Break,
}

pub(super) type Inlines = Vec<Inline>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Align {
    None,
    Left,
    Center,
    Right,
}

pub(super) struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

pub(super) enum Block {
    Title(Inlines),
    Heading(u8, Inlines),
    Paragraph(Inlines),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Table {
        aligns: Vec<Align>,
        header: Vec<Inlines>,
        rows: Vec<Vec<Inlines>>,
    },
    Code(String),
    Quote(Vec<Block>),
    Rule,
}

/// A parsed document ready to be written.
pub(super) struct Doc {
    pub title: Option<String>,
    pub blocks: Vec<Block>,
}

/// Only web and mail links are kept; anything else (javascript:, file:, ...) stays plain text.
pub(super) fn safe_url(url: &str) -> Option<String> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:"))
        .then(|| url.to_string())
}

pub(super) fn plain(text: impl Into<String>) -> Inline {
    Inline::Text {
        text: text.into(),
        style: Style::default(),
        link: None,
    }
}

/// Text of the inline run, for titles and document properties.
pub(super) fn inline_text(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|i| match i {
            Inline::Text { text, .. } => text.as_str(),
            Inline::Break => " ",
        })
        .collect()
}
