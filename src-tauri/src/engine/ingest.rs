//! Bringing outside material into a research run (`knowledge_ingest` node).
//!
//! Every source (a web page or a file of the project) is saved as plain text in a folder of the
//! project, with a header that says where it came from, when and with which hash, and is entered
//! in the research notebook as a `source`. The knowledge index (`knowledge_rag`) already indexes
//! whatever is in the project, so ingested text becomes searchable by pointing a Knowledge node
//! at the same folder.
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Most text kept from one source, in characters.
pub const MAX_SOURCE_CHARS: usize = 400_000;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Ingested {
    pub source: String,
    /// Where the text was saved, relative to the project.
    pub path: String,
    /// The notebook key of the source.
    pub key: String,
    pub chars: usize,
    pub sha256: String,
    /// Whether the saved text differs from what was there before.
    pub changed: bool,
}

pub fn is_url(source: &str) -> bool {
    let lower = source.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Short stable name for a source: the same address always gives the same key and file.
pub fn short_id(source: &str) -> String {
    sha256_hex(source.trim())[..10].to_string()
}

pub fn source_key(source: &str) -> String {
    format!("s-{}", short_id(source))
}

/// The readable text of an HTML page, keeping paragraphs apart (unlike `verifier::page_text`,
/// which flattens and lower-cases it for comparing quotes).
pub fn readable_text(html: &str) -> String {
    let mut text = html.to_string();
    for pattern in [
        r"(?is)<script\b.*?</script>",
        r"(?is)<style\b.*?</style>",
        r"(?is)<!--.*?-->",
    ] {
        text = Regex::new(pattern)
            .expect("static pattern")
            .replace_all(&text, " ")
            .into_owned();
    }
    let breaks = Regex::new(
        r"(?i)</?(p|div|br|li|ul|ol|tr|h[1-6]|section|article|table|pre|blockquote)\b[^>]*>",
    )
    .expect("static pattern");
    text = breaks.replace_all(&text, "\n").into_owned();
    text = Regex::new(r"(?s)<[^>]*>")
        .expect("static pattern")
        .replace_all(&text, "")
        .into_owned();
    for (entity, plain) in [
        ("&nbsp;", " "),
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
    ] {
        text = text.replace(entity, plain);
    }
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

/// The title of a page, if it has one.
pub fn page_title(html: &str) -> Option<String> {
    let found = Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
        .ok()?
        .captures(html)?
        .get(1)?
        .as_str()
        .to_string();
    let title = readable_text(&found).replace('\n', " ");
    (!title.is_empty()).then_some(title)
}

/// The file's contents: a header saying where the text came from, then the text.
pub fn document(source: &str, title: Option<&str>, fetched_at: &str, text: &str) -> String {
    let mut out = format!("---\nsource: {source}\n");
    if let Some(title) = title {
        out.push_str(&format!("title: {}\n", title.replace('\n', " ")));
    }
    out.push_str(&format!(
        "fetched_at: {fetched_at}\nsha256: {}\n---\n\n{text}\n",
        sha256_hex(text)
    ));
    out
}

pub fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_SOURCE_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_SOURCE_CHARS).collect();
    format!("{cut}\n[text cut at {MAX_SOURCE_CHARS} characters]")
}

pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .map(|t| t.to_rfc3339())
        .unwrap_or_else(|| secs.to_string())
}

/// The sha256 stored in an earlier ingestion of the same source, if the file exists.
pub fn previous_hash(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .take(8)
        .find_map(|line| line.strip_prefix("sha256: ").map(|h| h.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_become_readable_text_with_paragraphs() {
        let html = "<html><head><title> Primes &amp; more </title><style>p{}</style></head><body><h1>Title</h1><p>First   para.</p><script>var x=1;</script><p>Second<br>line</p><!-- hidden --></body></html>";
        let text = readable_text(html);
        assert_eq!(text, "Primes & more\nTitle\nFirst para.\nSecond\nline");
        assert_eq!(page_title(html).as_deref(), Some("Primes & more"));
        assert_eq!(page_title("<p>no title</p>"), None);
    }

    #[test]
    fn a_source_has_one_key_whatever_its_spelling_around_the_edges() {
        assert_eq!(
            source_key("https://a.org/x"),
            source_key("  https://a.org/x ")
        );
        assert_ne!(source_key("https://a.org/x"), source_key("https://a.org/y"));
        assert!(is_url("HTTPS://a.org") && !is_url("notes/a.md") && !is_url("ftp://a.org"));
    }

    #[test]
    fn the_saved_text_carries_where_it_came_from_and_can_be_compared_later() {
        let doc = document(
            "https://a.org/x",
            Some("A page"),
            "2026-12-05T00:00:00+00:00",
            "body text",
        );
        assert!(
            doc.starts_with("---\nsource: https://a.org/x\ntitle: A page\nfetched_at: 2026-12-05")
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.md");
        std::fs::write(&file, &doc).unwrap();
        assert_eq!(previous_hash(&file), Some(sha256_hex("body text")));
        assert_eq!(previous_hash(&dir.path().join("missing.md")), None);
    }

    #[test]
    fn very_long_text_is_cut_and_says_so() {
        let long = "a".repeat(MAX_SOURCE_CHARS + 10);
        let clipped = clip(&long);
        assert!(
            clipped.ends_with("characters]") && clipped.chars().count() < MAX_SOURCE_CHARS + 60
        );
        assert_eq!(clip("short"), "short");
    }
}
