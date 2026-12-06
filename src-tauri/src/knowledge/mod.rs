pub mod external;

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const IGNORED_DIRS: &[&str] = &[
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

const DEFAULT_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "c", "cc", "cpp", "cxx", "h", "hpp", "hh",
    "go", "java", "kt", "cs", "swift", "rb", "php", "md", "txt", "rst", "json", "toml", "yaml",
    "yml", "sql", "sh", "ps1", "cmake", "html", "css", "scss",
];

const DOCUMENT_EXTENSIONS: &[&str] = &["pdf", "docx", "odt", "xlsx", "pptx", "epub", "csv"];

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DOC_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INDEXED_FILES: usize = 2500;
const INDEX_VERSION: u32 = 2;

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
    pub mtime_secs: u64,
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
        dst.push(tok);
        if folded != *dst.last().unwrap() {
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

fn is_document_heading(line: &str) -> Option<String> {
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

fn extract_symbols(content: &str, ext: &str) -> Vec<String> {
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
        "md" | "rst" | "pdf" | "docx" | "odt" | "epub" | "txt" | "pptx" | "xlsx"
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

fn parse_page_marker(line: &str) -> Option<(String, usize)> {
    let t = line.trim();
    for (prefix, label) in [
        ("--- [Página ", "Pág."),
        ("## Slide ", "Slide"),
        ("--- [Capítulo ", "Cap."),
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

fn chunk_text(content: &str) -> Vec<RagChunk> {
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

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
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

fn resolve_base(workspace: &str) -> PathBuf {
    if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    }
}

// Restrictive mode deliberately builds a fresh, bounded in-memory index.
// The legacy .loors cache is not trusted or written by this path.
#[cfg(target_os = "linux")]
fn build_isolated_index(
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
            mtime_secs: 0,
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

pub fn build_or_update_index(
    workspace: &str,
    subpath: &str,
) -> Result<(KnowledgeIndex, IndexStats), String> {
    if crate::tools::commands::isolated_tools_required() {
        #[cfg(target_os = "linux")]
        {
            return build_isolated_index(workspace, subpath);
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err("Isolated knowledge indexing is unavailable on this platform".into());
        }
    }
    let ws_root = crate::tools::resolve_safe_path(workspace, ".")?;
    let scan_root = if subpath.trim().is_empty() || subpath.trim() == "." {
        ws_root.clone()
    } else {
        crate::tools::resolve_safe_path(workspace, subpath.trim())?
    };
    if !scan_root.exists() {
        return Err(format!(
            "Ruta de conocimiento no existe: '{}'",
            scan_root.display()
        ));
    }

    let cache_path = crate::tools::resolve_safe_path(workspace, ".loors/rag-index.json")?;
    let cached: HashMap<String, IndexedFile> = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<KnowledgeIndex>(&raw).ok())
        .filter(|idx| idx.version == INDEX_VERSION)
        .map(|idx| {
            idx.files
                .into_iter()
                .map(|f| (f.rel_path.clone(), f))
                .collect()
        })
        .unwrap_or_default();

    let mut disk_files = Vec::new();
    collect_files(&scan_root, &mut disk_files, 0);

    let mut files = Vec::with_capacity(disk_files.len());
    let mut reindexed_files = 0usize;
    let mut total_chunks = 0usize;

    for abs_path in disk_files {
        let rel = abs_path
            .strip_prefix(&ws_root)
            .unwrap_or(&abs_path)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(meta) = fs::metadata(&abs_path) else {
            continue;
        };
        let size = meta.len();
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if let Some(prev) = cached.get(&rel) {
            if prev.mtime_secs == mtime_secs && prev.size == size {
                total_chunks += prev.chunks.len();
                files.push(prev.clone());
                continue;
            }
        }

        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();
        let content = if DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
            let Ok(extracted) = crate::tools::docs::read_document_or_text_sync(&abs_path) else {
                continue;
            };
            extracted
        } else {
            let Ok(raw) = fs::read_to_string(&abs_path) else {
                continue;
            };
            raw
        };
        if content.trim().is_empty() {
            continue;
        }
        let symbols = extract_symbols(&content, &ext);
        let chunks = chunk_text(&content);
        total_chunks += chunks.len();
        reindexed_files += 1;
        files.push(IndexedFile {
            rel_path: rel,
            mtime_secs,
            size,
            symbols,
            chunks,
        });
    }

    let index = KnowledgeIndex {
        version: INDEX_VERSION,
        files,
    };
    if reindexed_files > 0 || !cache_path.exists() {
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = serde_json::to_string(&index) {
            let _ = fs::write(&cache_path, serialized);
        }
    }

    let stats = IndexStats {
        total_files: index.files.len(),
        reindexed_files,
        total_chunks,
    };
    Ok((index, stats))
}

fn char_4grams(tokens: &[String]) -> HashSet<String> {
    let mut grams = HashSet::new();
    for tok in tokens {
        let chars: Vec<char> = tok.chars().collect();
        if chars.len() < 4 {
            grams.insert(tok.clone());
            continue;
        }
        for w in chars.windows(4) {
            grams.insert(w.iter().collect());
        }
    }
    grams
}

fn format_chunk_citation(f: &IndexedFile, c: &RagChunk, score: f64) -> String {
    let mut meta_parts = Vec::new();
    if let Some(p) = &c.page_label {
        meta_parts.push(p.as_str());
    }
    if let Some(s) = &c.section_label {
        meta_parts.push(s.as_str());
    }
    if meta_parts.is_empty() {
        format!(
            "### {}:{}-{} (relevancia={:.3})\n```\n{}\n```\n\n",
            f.rel_path, c.start_line, c.end_line, score, c.text
        )
    } else {
        format!(
            "### {}:{}-{} [{}] (relevancia={:.3})\n```\n{}\n```\n\n",
            f.rel_path,
            c.start_line,
            c.end_line,
            meta_parts.join(" · "),
            score,
            c.text
        )
    }
}

/// Hybrid search combining BM25 lexical scoring, diacritic-folded character 4-gram similarity,
/// and optional dense vector cosine similarity fused via Reciprocal Rank Fusion (RRF).
pub fn search_hybrid_with_vectors(
    index: &KnowledgeIndex,
    query: &str,
    top_k: usize,
    max_chars: usize,
    query_vec: Option<&[f32]>,
    chunk_vecs: Option<&HashMap<String, Vec<f32>>>,
) -> String {
    let query_tokens: Vec<String> = {
        let mut seen = HashSet::new();
        tokenize(&query[..query.floor_char_boundary(4096)])
            .into_iter()
            .filter(|t| seen.insert(t.clone()))
            .take(64)
            .collect()
    };

    if query_tokens.is_empty() && query_vec.is_none() {
        return "No valid search terms for RAG.".to_string();
    }

    let mut all_chunks: Vec<(&IndexedFile, &RagChunk)> = Vec::new();
    let mut df: HashMap<&str, usize> = HashMap::new();
    let mut total_len = 0usize;

    for f in &index.files {
        for c in &f.chunks {
            total_len += c.length;
            for qt in &query_tokens {
                if c.tokens.contains_key(qt) {
                    *df.entry(qt.as_str()).or_insert(0) += 1;
                }
            }
            all_chunks.push((f, c));
        }
    }

    let n = all_chunks.len() as f64;
    if n == 0.0 {
        return "The knowledge index is empty.".to_string();
    }
    let avg_dl = (total_len as f64 / n).max(1.0);
    let k1 = 1.5_f64;
    let b = 0.75_f64;

    let query_grams = char_4grams(&query_tokens);

    let mut bm25_scores: Vec<(usize, f64)> = Vec::new();
    let mut ngram_scores: Vec<(usize, f64)> = Vec::new();
    let mut vec_scores: Vec<(usize, f64)> = Vec::new();

    for (idx, (f, c)) in all_chunks.iter().enumerate() {
        let dl = c.length as f64;
        let mut bm25 = 0.0_f64;
        let path_folded = fold_diacritics(&f.rel_path);
        let section_folded = c
            .section_label
            .as_deref()
            .map(fold_diacritics)
            .unwrap_or_default();

        for qt in &query_tokens {
            if let Some(&tf_u32) = c.tokens.get(qt) {
                let tf = tf_u32 as f64;
                let doc_freq = *df.get(qt.as_str()).unwrap_or(&0) as f64;
                let idf = ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                bm25 += idf * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avg_dl)));
            }
            if path_folded.contains(qt) {
                bm25 += 1.2;
            }
            if !section_folded.is_empty() && section_folded.contains(qt) {
                bm25 += 1.0;
            }
            if f.symbols.iter().any(|s| fold_diacritics(s).contains(qt)) {
                bm25 += 0.8;
            }
        }
        if bm25 > 0.0 {
            bm25_scores.push((idx, bm25));
        }

        if !query_grams.is_empty() {
            let chunk_keys: Vec<String> = c.tokens.keys().cloned().collect();
            let chunk_grams = char_4grams(&chunk_keys);
            if !chunk_grams.is_empty() {
                let overlap = query_grams.intersection(&chunk_grams).count() as f64;
                let sim =
                    overlap / (query_grams.len() as f64).sqrt() / (chunk_grams.len() as f64).sqrt();
                if sim >= 0.22 {
                    ngram_scores.push((idx, sim));
                }
            }
        }

        if let (Some(qv), Some(cvecs)) = (query_vec, chunk_vecs) {
            let h = crate::inference::embeddings::chunk_text_hash(&c.text);
            if let Some(cv) = cvecs.get(&h) {
                let cos = crate::inference::embeddings::cosine_similarity(qv, cv) as f64;
                if cos > 0.05 {
                    vec_scores.push((idx, cos));
                }
            }
        }
    }

    bm25_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ngram_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    vec_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let has_vectors = query_vec.is_some() && !vec_scores.is_empty();
    let mut rrf: HashMap<usize, f64> = HashMap::new();
    const RRF_K: f64 = 60.0;

    for (rank, (idx, _)) in bm25_scores.iter().enumerate() {
        *rrf.entry(*idx).or_insert(0.0) += 1.0 / (RRF_K + rank as f64 + 1.0);
    }
    for (rank, (idx, _)) in ngram_scores.iter().enumerate() {
        let weight = if has_vectors { 0.35 } else { 0.45 };
        *rrf.entry(*idx).or_insert(0.0) += weight / (RRF_K + rank as f64 + 1.0);
    }
    for (rank, (idx, _)) in vec_scores.iter().enumerate() {
        *rrf.entry(*idx).or_insert(0.0) += 1.15 / (RRF_K + rank as f64 + 1.0);
    }

    if rrf.is_empty() {
        return format!("No se encontraron fragmentos relevantes para: '{}'.", query);
    }

    let mut combined: Vec<(f64, usize)> = rrf.into_iter().map(|(idx, s)| (s, idx)).collect();
    combined.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = String::new();
    let limit_k = top_k.clamp(1, 20);
    for (score, idx) in combined.into_iter().take(limit_k) {
        let (f, c) = all_chunks[idx];
        let block = format_chunk_citation(f, c, score);
        if out.len() + block.len() > max_chars {
            if out.is_empty() {
                out.push_str(&block[..block.floor_char_boundary(max_chars)]);
            }
            break;
        }
        out.push_str(&block);
    }
    out.trim_end().to_string()
}

pub fn search_bm25(index: &KnowledgeIndex, query: &str, top_k: usize, max_chars: usize) -> String {
    search_hybrid_with_vectors(index, query, top_k, max_chars, None, None)
}

pub fn build_knowledge_tree(
    index: &KnowledgeIndex,
    subpath_filter: Option<&str>,
    max_chars: usize,
) -> String {
    let filter_norm = subpath_filter
        .map(|s| {
            s.trim()
                .replace('\\', "/")
                .trim_start_matches("./")
                .to_string()
        })
        .filter(|s| !s.is_empty() && s != ".");

    let mut out = String::from("# Árbol de Conocimiento (Repo Map)\n");
    let mut included = 0usize;
    let mut omitted = 0usize;

    for f in &index.files {
        if let Some(prefix) = &filter_norm {
            if !f.rel_path.starts_with(prefix) && !f.rel_path.contains(prefix) {
                continue;
            }
        }
        let line = if f.symbols.is_empty() {
            format!("- {}\n", f.rel_path)
        } else {
            let preview = f
                .symbols
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let extra = if f.symbols.len() > 8 {
                format!(" (+{})", f.symbols.len() - 8)
            } else {
                String::new()
            };
            format!("- {} :: {}{}\n", f.rel_path, preview, extra)
        };

        if out.len() + line.len() > max_chars {
            omitted += 1;
            continue;
        }
        out.push_str(&line);
        included += 1;
    }

    if omitted > 0 {
        out.push_str(&format!(
            "... (+{omitted} archivos adicionales omitidos por límite de {max_chars} chars; usa search_knowledge o filtra por subcarpeta)\n"
        ));
    }
    if included == 0 {
        return "No hay archivos indexados que coincidan con el filtro.".to_string();
    }
    out.trim_end().to_string()
}

pub(crate) async fn knowledge_vectors(
    index: &KnowledgeIndex,
    workspace: &str,
    query: &str,
    model: &str,
    llama_bin: Option<&Path>,
) -> (Option<Vec<f32>>, Option<HashMap<String, Vec<f32>>>) {
    let query = query.trim();
    if query.is_empty()
        || model.trim().is_empty()
        || crate::tools::commands::isolated_tools_required()
    {
        return (None, None);
    }
    let mut texts = vec![query.to_owned()];
    texts.extend(
        index
            .files
            .iter()
            .flat_map(|f| f.chunks.iter().map(|c| c.text.clone())),
    );
    match crate::inference::embeddings::embed_with_workspace_cache(
        &resolve_base(workspace),
        model,
        llama_bin,
        &texts,
    )
    .await
    {
        Ok(vectors) => (
            vectors
                .get(&crate::inference::embeddings::chunk_text_hash(query))
                .cloned(),
            Some(vectors),
        ),
        Err(_) => (None, None),
    }
}

/// Async Knowledge / RAG query supporting optional dense vector embeddings + RRF fusion.
#[allow(clippy::too_many_arguments)]
pub async fn query_knowledge_with_embeddings(
    workspace: &str,
    subpath: &str,
    mode: &str,
    query: &str,
    top_k: usize,
    max_chars: usize,
    embedding_model: Option<&str>,
    llama_bin: Option<&Path>,
) -> Result<(String, IndexStats), String> {
    let ws_owned = workspace.to_string();
    let sub_owned = subpath.to_string();
    let (index, stats) =
        tokio::task::spawn_blocking(move || build_or_update_index(&ws_owned, &sub_owned))
            .await
            .map_err(|e| format!("RAG indexing worker error: {e}"))??;
    let budget = max_chars.clamp(500, 32_000);

    if mode == "tree" {
        return Ok((build_knowledge_tree(&index, None, budget), stats));
    }

    let (query_vec, chunk_vecs) = knowledge_vectors(
        &index,
        workspace,
        query,
        embedding_model.unwrap_or_default(),
        llama_bin,
    )
    .await;

    let result = match mode {
        "rag" | "semantic" => search_hybrid_with_vectors(
            &index,
            query,
            top_k,
            budget,
            query_vec.as_deref(),
            chunk_vecs.as_ref(),
        ),
        _ => {
            let tree_budget = (budget * 2) / 5;
            let rag_budget = budget.saturating_sub(tree_budget);
            let tree = build_knowledge_tree(&index, None, tree_budget);
            let rag = search_hybrid_with_vectors(
                &index,
                query,
                top_k,
                rag_budget,
                query_vec.as_deref(),
                chunk_vecs.as_ref(),
            );
            format!("{tree}\n\n# Fragmentos RAG más relevantes\n{rag}")
        }
    };

    Ok((result, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn isolated_index_ignores_external_links_and_untrusted_cache() {
        use std::os::unix::fs::symlink;
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::create_dir(root.join(".loors")).unwrap();
        fs::write(root.join(".loors/rag-index.json"), "untrusted cache").unwrap();
        fs::write(root.join("local.rs"), "pub fn local_symbol() {}").unwrap();
        fs::write(root.join(".env.json"), "hidden token").unwrap();
        fs::write(
            outside.path().join("external.rs"),
            "pub fn external_secret() {}",
        )
        .unwrap();
        symlink(outside.path(), root.join("escape")).unwrap();
        symlink(outside.path().join("external.rs"), root.join("linked.rs")).unwrap();
        let canonical = root.canonicalize().unwrap();
        let (index, stats) = build_isolated_index(canonical.to_str().unwrap(), ".").unwrap();
        assert_eq!(stats.total_files, 1);
        assert_eq!(index.files[0].rel_path, "local.rs");
        assert!(search_bm25(&index, "local_symbol", 1, 1000).contains("local_symbol"));
        assert_eq!(
            fs::read_to_string(root.join(".loors/rag-index.json")).unwrap(),
            "untrusted cache"
        );
        assert!(build_isolated_index(canonical.to_str().unwrap(), "..").is_err());
    }

    #[test]
    fn tokenizes_camel_and_snake_case() {
        let toks = tokenize("parseWasmFunction bounds_check");
        assert!(toks.contains(&"parsewasmfunction".to_string()));
        assert!(toks.contains(&"parse".to_string()));
        assert!(toks.contains(&"wasm".to_string()));
        assert!(toks.contains(&"function".to_string()));
        assert!(toks.contains(&"bounds".to_string()));
        assert!(toks.contains(&"check".to_string()));
    }

    #[tokio::test]
    async fn builds_tree_and_bm25_search_on_temp_repo() {
        let dir = std::env::temp_dir().join(format!(
            "loors-rag-test-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(dir.join("src"));
        fs::write(
            dir.join("src").join("auth.rs"),
            "pub struct AuthManager {}\npub fn verifyJwtToken(token: &str) -> bool {\n    token.starts_with(\"eyJ\")\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("src").join("math.rs"),
            "pub fn addNumbers(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();

        let (tree_and_rag, stats) = query_knowledge_with_embeddings(
            &dir.to_string_lossy(),
            "",
            "hybrid",
            "verify jwt token",
            3,
            4000,
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(stats.total_files, 2);
        assert!(tree_and_rag.contains("AuthManager"));
        assert!(tree_and_rag.contains("verifyJwtToken"));
        assert!(tree_and_rag.contains("src/auth.rs"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn indexes_docx_and_cites_pages_and_clauses_with_diacritic_folding() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("contrato_marco.docx");
        {
            let f = fs::File::create(&docx_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("word/document.xml", opts).unwrap();
            zw.write_all(
                br#"<w:document><w:body><w:p><w:r><w:t>Cl&#225;usula 4. Resoluci&#243;n e Indemnizaci&#243;n</w:t></w:r></w:p><w:p><w:r><w:t>El incumplimiento grave faculta la resoluci&#243;n anticipada con indemnizaci&#243;n de da&#241;os.</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();
            zw.finish().unwrap();
        }
        // Also verify numeric entity or UTF-8 page-marked text
        fs::write(
            dir.path().join("anexo_normativo.txt"),
            "--- [Página 7] ---\nArtículo 15. Confidencialidad\nLas partes guardarán secreto durante cinco años.\n",
        )
        .unwrap();

        let (out, stats) = query_knowledge_with_embeddings(
            dir.path().to_str().unwrap(),
            "",
            "hybrid",
            "articulo 15 confidencialidad cinco anos",
            3,
            5000,
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(stats.total_files, 2);
        assert!(out.contains("contrato_marco.docx"), "got: {out}");
        assert!(out.contains("anexo_normativo.txt"), "got: {out}");
        assert!(out.contains("[Pág. 7"), "expected page citation in: {out}");
        assert!(
            out.contains("Artículo 15"),
            "expected article citation in: {out}"
        );
    }

    #[test]
    fn hybrid_rrf_boosts_dense_vector_matches() {
        let tf_map = |s: &str| {
            let mut m = HashMap::new();
            for t in tokenize(s) {
                *m.entry(t).or_insert(0) += 1;
            }
            m
        };
        let index = KnowledgeIndex {
            version: INDEX_VERSION,
            files: vec![IndexedFile {
                rel_path: "arrendamiento.md".into(),
                mtime_secs: 0,
                size: 100,
                symbols: vec![],
                chunks: vec![
                    RagChunk {
                        start_line: 1,
                        end_line: 5,
                        text: "Cláusula 1: El horario de apertura del local será de 9 a 20h."
                            .into(),
                        tokens: tf_map(
                            "Cláusula 1: El horario de apertura del local será de 9 a 20h.",
                        ),
                        length: 12,
                        page_label: Some("Pág. 1".into()),
                        section_label: Some("Cláusula 1".into()),
                    },
                    RagChunk {
                        start_line: 6,
                        end_line: 10,
                        text: "Cláusula 9: Facultad de desistimiento anticipado del arrendatario."
                            .into(),
                        tokens: tf_map(
                            "Cláusula 9: Facultad de desistimiento anticipado del arrendatario.",
                        ),
                        length: 9,
                        page_label: Some("Pág. 4".into()),
                        section_label: Some("Cláusula 9".into()),
                    },
                ],
            }],
        };

        let q = "terminar alquiler antes de tiempo";
        let q_vec = vec![0.0_f32, 1.0_f32];
        let mut chunk_vecs = HashMap::new();
        chunk_vecs.insert(
            crate::inference::embeddings::chunk_text_hash(&index.files[0].chunks[0].text),
            vec![1.0_f32, 0.0_f32],
        );
        chunk_vecs.insert(
            crate::inference::embeddings::chunk_text_hash(&index.files[0].chunks[1].text),
            vec![0.0_f32, 1.0_f32],
        );

        let res = search_hybrid_with_vectors(&index, q, 1, 2000, Some(&q_vec), Some(&chunk_vecs));
        assert!(res.contains("desistimiento anticipado"), "got: {res}");
        assert!(res.contains("Pág. 4"), "got: {res}");
    }
}
