//! The files of a knowledge folder: which are read, and how they are cut into chunks.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".loors",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
];

pub(super) const DEFAULT_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "c", "cc", "cpp", "cxx", "h", "hpp", "hh",
    "go", "java", "kt", "cs", "swift", "rb", "php", "md", "txt", "rst", "json", "toml", "yaml",
    "yml", "sql", "sh", "ps1", "cmake", "html", "css", "scss",
];

pub(super) const DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "doc", "odt", "xlsx", "xls", "pptx", "ppt", "epub", "csv",
];

pub(super) const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const MAX_DOC_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_INDEXED_FILES: usize = 2500;
pub(super) const INDEX_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagChunk {
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    pub tokens: HashMap<String, u32>,
    pub length: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    pub rel_path: String,
    /// When the file was last changed, in milliseconds.
    pub mtime_ms: u64,
    pub size: u64,
    pub symbols: Vec<String>,
    pub chunks: Vec<RagChunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeIndex {
    pub version: u32,
    pub files: Vec<IndexedFile>,
}

#[derive(Debug, Clone)]
pub struct IndexStats {
    pub total_files: usize,
    pub reindexed_files: usize,
    pub total_chunks: usize,
}

/// Folds common Latin/Spanish diacritics to ASCII lowercase so searches work with or without accents.
pub fn fold_diacritics(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        for lc in ch.to_lowercase() {
            match lc {
                'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => out.push('a'),
                'é' | 'è' | 'ë' | 'ê' => out.push('e'),
                'í' | 'ì' | 'ï' | 'î' => out.push('i'),
                'ó' | 'ò' | 'ö' | 'ô' | 'õ' => out.push('o'),
                'ú' | 'ù' | 'ü' | 'û' => out.push('u'),
                'ñ' => out.push('n'),
                'ç' => out.push('c'),
                _ => out.push(lc),
            }
        }
    }
    out
}

/// Splits text into lowercase searchable tokens, breaking snake_case and camelCase
/// while also keeping the full identifier and diacritic-folded variants.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();

    let push_with_fold = |tok: String, dst: &mut Vec<String>| {
        let folded = fold_diacritics(&tok);
        let differs = folded != tok;
        dst.push(tok);
        if differs {
            dst.push(folded);
        }
    };

    let flush = |word: &str, dst: &mut Vec<String>| {
        if word.len() < 2 {
            return;
        }
        let lower = word.to_lowercase();
        push_with_fold(lower.clone(), dst);

        // Split snake_case / camelCase parts if multi-part
        let mut parts: Vec<String> = Vec::new();
        for seg in word.split('_') {
            if seg.is_empty() {
                continue;
            }
            let mut cur = String::new();
            let chars: Vec<char> = seg.chars().collect();
            for (i, &c) in chars.iter().enumerate() {
                if i > 0
                    && c.is_uppercase()
                    && (chars[i - 1].is_lowercase()
                        || (i + 1 < chars.len() && chars[i + 1].is_lowercase()))
                {
                    if cur.len() >= 2 {
                        parts.push(cur.to_lowercase());
                    }
                    cur.clear();
                }
                cur.push(c);
            }
            if cur.len() >= 2 {
                parts.push(cur.to_lowercase());
            }
        }
        for p in parts {
            if p != lower {
                push_with_fold(p, dst);
            }
        }
    };

    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            current.push(ch);
        } else if !current.is_empty() {
            flush(&current, &mut out);
            current.clear();
        }
    }
    if !current.is_empty() {
        flush(&current, &mut out);
    }
    out
}

pub(super) fn is_document_heading(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    if t.starts_with('#') {
        let heading = t.trim_start_matches('#').trim();
        if !heading.is_empty() {
            return Some(heading.chars().take(70).collect());
        }
    }
    static HEADING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:art[íi]culo|cl[áa]usula|cap[íi]tulo|secci[óo]n|anexo|t[íi]tulo|disposici[óo]n|section|article|clause|chapter)\s+[0-9IVXLCDMivxlcdmªº.\-]+.*",
    )
    .expect("valid section heading regex")
    });
    if HEADING.is_match(t) {
        return Some(t.chars().take(70).collect());
    }
    None
}

pub(super) fn extract_symbols(content: &str, ext: &str) -> Vec<String> {
    let mut symbols = Vec::new();
    let re_code = Regex::new(
        r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:export\s+)?(?:default\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|struct|enum|trait|impl|class|interface|type|function|def|const|namespace)\s+([A-Za-z_][A-Za-z0-9_:<>]*)",
    )
    .ok();
    let re_cpp = Regex::new(
        r"^\s*(?:inline\s+|static\s+|virtual\s+|constexpr\s+)*(?:[A-Za-z_][A-Za-z0-9_:<>*&\s]+?)\s+([A-Za-z_][A-Za-z0-9_:~]*)\s*\([^;]*\)\s*(?:const\s*)?(?:override\s*)?\{?\s*$",
    )
    .ok();

    let is_doc = matches!(
        ext,
        "md" | "rst"
            | "pdf"
            | "docx"
            | "doc"
            | "odt"
            | "epub"
            | "txt"
            | "pptx"
            | "ppt"
            | "xlsx"
            | "xls"
    );

    for line in content.lines().take(5000) {
        if symbols.len() >= 32 {
            break;
        }
        if is_doc {
            if let Some(heading) = is_document_heading(line) {
                let sym = format!("# {heading}");
                if !symbols.contains(&sym) {
                    symbols.push(sym);
                }
            }
            continue;
        }
        if let Some(re) = &re_code {
            if let Some(caps) = re.captures(line) {
                if let Some(m) = caps.get(1) {
                    let s = m.as_str().to_string();
                    if !symbols.contains(&s) {
                        symbols.push(s);
                    }
                    continue;
                }
            }
        }
        if matches!(ext, "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hh") {
            if let Some(re) = &re_cpp {
                if let Some(caps) = re.captures(line) {
                    if let Some(m) = caps.get(1) {
                        let name = m.as_str();
                        if !matches!(name, "if" | "for" | "while" | "switch" | "catch" | "return")
                            && !symbols.iter().any(|s| s == name)
                        {
                            symbols.push(name.to_string());
                        }
                    }
                }
            }
        }
    }
    symbols
}

pub(super) fn parse_page_marker(line: &str) -> Option<(String, usize)> {
    let t = line.trim();
    for (prefix, label) in [
        ("--- [Page ", "Page"),
        ("## Slide ", "Slide"),
        ("--- [Chapter ", "Ch."),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let digits = rest
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .split(|c: char| !c.is_ascii_digit())
                .next()?;
            return Some((label.into(), digits.parse().ok()?));
        }
    }
    None
}

pub(super) fn chunk_text(content: &str) -> Vec<RagChunk> {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let mut line_pages: Vec<Option<(String, usize)>> = Vec::with_capacity(lines.len());
    let mut line_sections: Vec<Option<String>> = Vec::with_capacity(lines.len());
    let mut cur_page: Option<(String, usize)> = None;
    let mut cur_section: Option<String> = None;

    for &line in &lines {
        if let Some(p) = parse_page_marker(line) {
            cur_page = Some(p);
        } else if let Some(sec) = is_document_heading(line) {
            cur_section = Some(sec);
        }
        line_pages.push(cur_page.clone());
        line_sections.push(cur_section.clone());
    }

    let chunk_lines = 45usize;
    let overlap = 6usize;
    let mut chunks = Vec::new();
    let mut start = 0usize;

    while start < lines.len() {
        let end = (start + chunk_lines).min(lines.len());
        let slice_text = lines[start..end].join("\n");
        let toks = tokenize(&slice_text);
        if !toks.is_empty() {
            let mut tf: HashMap<String, u32> = HashMap::new();
            for t in &toks {
                *tf.entry(t.clone()).or_insert(0) += 1;
            }
            let first_p = line_pages[start..end].iter().flatten().next().cloned();
            let last_p = line_pages[start..end].iter().flatten().last().cloned();
            let page_label = match (first_p, last_p) {
                (Some((kind, a)), Some((_, b))) if a == b => Some(format!("{kind} {a}")),
                (Some((kind, a)), Some((_, b))) => Some(format!("{kind} {a}-{b}")),
                _ => None,
            };
            let section_label = line_sections[start]
                .clone()
                .or_else(|| line_sections[start..end].iter().flatten().next().cloned());

            chunks.push(RagChunk {
                start_line: start + 1,
                end_line: end,
                text: slice_text,
                tokens: tf,
                length: toks.len(),
                page_label,
                section_label,
            });
        }
        if end >= lines.len() {
            break;
        }
        start = end.saturating_sub(overlap);
    }
    chunks
}

pub(super) fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 14 || out.len() >= MAX_INDEXED_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for p in paths {
        if out.len() >= MAX_INDEXED_FILES {
            break;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_symlink() {
            continue;
        }
        if p.is_dir() {
            if IGNORED_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name)) {
                continue;
            }
            collect_files(&p, out, depth + 1);
        } else if p.is_file() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .unwrap_or_default();
            let is_doc = DOCUMENT_EXTENSIONS.iter().any(|allowed| *allowed == ext);
            let is_text = DEFAULT_EXTENSIONS.iter().any(|allowed| *allowed == ext);
            if !is_doc && !is_text {
                continue;
            }
            let max_bytes = if is_doc {
                MAX_DOC_BYTES
            } else {
                MAX_FILE_BYTES
            };
            if let Ok(meta) = fs::metadata(&p) {
                if meta.len() <= max_bytes && meta.len() > 0 {
                    out.push(p);
                }
            }
        }
    }
}

pub(super) fn resolve_base(workspace: &str) -> PathBuf {
    if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    }
}

// Restrictive mode deliberately builds a fresh, bounded in-memory index.
// The legacy .loors cache is not trusted or written by this path.
#[cfg(target_os = "linux")]
pub(super) fn build_isolated_index(
    workspace: &str,
    subpath: &str,
) -> Result<(KnowledgeIndex, IndexStats), String> {
    const FILE_LIMIT: usize = 128;
    const READ_LIMIT: u64 = 128 * 1024;
    const CONTENT_LIMIT: usize = 4 * 1024 * 1024;
    const CHUNK_LIMIT: usize = 1024;
    let root = crate::tools::workspace_root(workspace)?;
    let start = Path::new(if subpath.trim().is_empty() {
        "."
    } else {
        subpath.trim()
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let (names, _) = crate::tools::isolated_list_paths(&root, start, true, 1500)?;
    let mut files = Vec::new();
    let mut total_bytes = 0usize;
    let mut total_chunks = 0usize;
    let mut attempts = 0usize;
    for name in names {
        if attempts >= FILE_LIMIT
            || total_bytes >= CONTENT_LIMIT
            || total_chunks >= CHUNK_LIMIT
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        let relative = start.join(&name);
        if relative.components().any(|component| {
            let value = component.as_os_str().to_string_lossy();
            let lower = value.to_ascii_lowercase();
            IGNORED_DIRS
                .iter()
                .any(|dir| dir.eq_ignore_ascii_case(&lower))
                || lower.starts_with(".env")
                || lower.starts_with('.') && lower != "."
                || matches!(
                    lower.as_str(),
                    "credentials.json" | "secrets.json" | "secrets.yaml" | "secrets.yml"
                )
        }) {
            continue;
        }
        let ext = relative
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !DEFAULT_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        attempts += 1;
        let allowance = READ_LIMIT.min((CONTENT_LIMIT - total_bytes) as u64);
        let Ok(content) = crate::tools::isolated_read_text_with_limit(&root, &relative, allowance)
        else {
            continue;
        };
        if content.is_empty() || content.contains('\0') {
            continue;
        }
        total_bytes += content.len();
        // Limit line/token fanout before constructing the inverted index.
        let sample = content.lines().take(4000).collect::<Vec<_>>().join("\n");
        let chunks = chunk_text(&sample)
            .into_iter()
            .take(CHUNK_LIMIT - total_chunks)
            .collect::<Vec<_>>();
        if chunks.is_empty() {
            continue;
        }
        total_chunks += chunks.len();
        files.push(IndexedFile {
            rel_path: relative
                .strip_prefix(".")
                .unwrap_or(&relative)
                .to_string_lossy()
                .into_owned(),
            mtime_ms: 0,
            size: content.len() as u64,
            symbols: extract_symbols(&sample, &ext),
            chunks,
        });
    }
    let stats = IndexStats {
        total_files: files.len(),
        reindexed_files: files.len(),
        total_chunks,
    };
    Ok((KnowledgeIndex { version: 1, files }, stats))
}
