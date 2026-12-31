//! Building the index of a folder and searching it, by words and by meaning.

#[cfg(target_os = "linux")]
use super::corpus::build_isolated_index;
use super::corpus::{
    chunk_text, collect_files, extract_symbols, fold_diacritics, resolve_base, tokenize,
    IndexStats, IndexedFile, KnowledgeIndex, RagChunk, DOCUMENT_EXTENSIONS, INDEX_VERSION,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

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
            "Knowledge path does not exist: '{}'",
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
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        if let Some(prev) = cached.get(&rel) {
            if prev.mtime_ms == mtime_ms && prev.size == size {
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
            let Some(text) = fs::read(&abs_path)
                .ok()
                .and_then(|raw| crate::tools::docs::decode_text(raw).ok())
            else {
                continue;
            };
            text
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
            mtime_ms,
            size,
            symbols,
            chunks,
        });
    }

    let mut index = KnowledgeIndex {
        version: INDEX_VERSION,
        files,
    };
    if reindexed_files > 0 || !cache_path.exists() {
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
            keep_out_of_git(parent);
        }
        // What was indexed of other folders stays in the file, or two steps that search different
        // folders would index everything again on every run.
        let searched = index.files.len();
        let elsewhere = cached.into_values().filter(|file| {
            let path = ws_root.join(&file.rel_path);
            !path.starts_with(&scan_root) && path.is_file()
        });
        index.files.extend(elsewhere);
        if let Ok(serialized) = serde_json::to_string(&index) {
            let _ = crate::safe_write::replace_file(&cache_path, serialized.as_bytes());
        }
        index.files.truncate(searched);
    }

    let stats = IndexStats {
        total_files: index.files.len(),
        reindexed_files,
        total_chunks,
    };
    Ok((index, stats))
}

/// The index is a copy of the project, so Git does not have to see it. The rest of `.loors`, such
/// as the skills, may be there to share. A `.gitignore` that is already there stays as it is.
fn keep_out_of_git(folder: &Path) {
    use std::io::Write;
    let made = fs::File::create_new(folder.join(".gitignore"));
    if let Ok(mut file) = made {
        let _ = file.write_all(b"rag-index.json\n.gitignore\n");
    }
}

pub(super) fn char_4grams(tokens: &[String]) -> HashSet<String> {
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

pub(super) fn format_chunk_citation(f: &IndexedFile, c: &RagChunk, score: f64) -> String {
    let mut meta_parts = Vec::new();
    if let Some(p) = &c.page_label {
        meta_parts.push(p.as_str());
    }
    if let Some(s) = &c.section_label {
        meta_parts.push(s.as_str());
    }
    if meta_parts.is_empty() {
        format!(
            "### {}:{}-{} (relevance={:.3})\n```\n{}\n```\n\n",
            f.rel_path, c.start_line, c.end_line, score, c.text
        )
    } else {
        format!(
            "### {}:{}-{} [{}] (relevance={:.3})\n```\n{}\n```\n\n",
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
        return format!("No relevant fragments found for: '{}'.", query);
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

    let mut out = String::from("# Knowledge Tree (Repo Map)\n");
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
            "... (+{omitted} more files omitted because of the {max_chars}-char limit; use search_knowledge or filter by subfolder)\n"
        ));
    }
    if included == 0 {
        return "No indexed files match the filter.".to_string();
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

/// A question to the project's own files.
pub struct KnowledgeQuery<'a> {
    pub workspace: &'a str,
    /// Only this folder of the workspace; empty for all of it.
    pub subpath: &'a str,
    /// `tree`, `rag`, `semantic`, or both the tree and the fragments.
    pub mode: &'a str,
    pub query: &'a str,
    pub top_k: usize,
    pub max_chars: usize,
    pub embedding_model: Option<&'a str>,
    pub llama_bin: Option<&'a Path>,
}

/// Searches by words and, with an embedding model, by meaning too, joining both rankings.
pub async fn query_knowledge_with_embeddings(
    query: KnowledgeQuery<'_>,
) -> Result<(String, IndexStats), String> {
    let KnowledgeQuery {
        workspace,
        subpath,
        mode,
        query,
        top_k,
        max_chars,
        embedding_model,
        llama_bin,
    } = query;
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
            format!("{tree}\n\n# Most relevant RAG fragments\n{rag}")
        }
    };

    Ok((result, stats))
}
