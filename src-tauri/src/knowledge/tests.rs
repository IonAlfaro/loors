use super::*;
use std::collections::HashMap;
use std::fs;
use std::time::UNIX_EPOCH;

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
fn the_index_is_not_a_change_for_git() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let git = |args: &[&str]| {
        let run = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output();
        String::from_utf8(run.unwrap().stdout).unwrap()
    };
    git(&["init", "-q"]);
    fs::create_dir_all(root.join(".loors/skills")).unwrap();
    fs::write(root.join(".loors/skills/mine.md"), "a skill").unwrap();
    build_or_update_index(root.to_str().unwrap(), ".").unwrap();
    assert!(root.join(".loors/rag-index.json").is_file());
    let seen = git(&["status", "--porcelain", "-uall"]);
    assert_eq!(seen.trim(), "?? .loors/skills/mine.md");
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

    let (tree_and_rag, stats) = query_knowledge_with_embeddings(KnowledgeQuery {
        workspace: &dir.to_string_lossy(),
        subpath: "",
        mode: "hybrid",
        query: "verify jwt token",
        top_k: 3,
        max_chars: 4000,
        embedding_model: None,
        llama_bin: None,
    })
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
            "--- [Page 7] ---\nArtículo 15. Confidencialidad\nLas partes guardarán secreto durante cinco años.\n",
        )
        .unwrap();

    let (out, stats) = query_knowledge_with_embeddings(KnowledgeQuery {
        workspace: dir.path().to_str().unwrap(),
        subpath: "",
        mode: "hybrid",
        query: "articulo 15 confidencialidad cinco anos",
        top_k: 3,
        max_chars: 5000,
        embedding_model: None,
        llama_bin: None,
    })
    .await
    .unwrap();

    assert_eq!(stats.total_files, 2);
    assert!(out.contains("contrato_marco.docx"), "got: {out}");
    assert!(out.contains("anexo_normativo.txt"), "got: {out}");
    assert!(out.contains("[Page 7"), "expected page citation in: {out}");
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
            mtime_ms: 0,
            size: 100,
            symbols: vec![],
            chunks: vec![
                RagChunk {
                    start_line: 1,
                    end_line: 5,
                    text: "Cláusula 1: El horario de apertura del local será de 9 a 20h.".into(),
                    tokens: tf_map("Cláusula 1: El horario de apertura del local será de 9 a 20h."),
                    length: 12,
                    page_label: Some("Page 1".into()),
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
                    page_label: Some("Page 4".into()),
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
    assert!(res.contains("Page 4"), "got: {res}");
}

#[test]
fn searching_one_folder_keeps_what_was_indexed_of_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_str().unwrap();
    for name in ["a", "b"] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(dir.path().join(name).join("note.md"), "invoice terms").unwrap();
    }
    assert_eq!(build_or_update_index(ws, "a").unwrap().1.reindexed_files, 1);
    assert_eq!(build_or_update_index(ws, "b").unwrap().1.reindexed_files, 1);
    let (index, stats) = build_or_update_index(ws, "a").unwrap();
    assert_eq!((stats.total_files, stats.reindexed_files), (1, 0));
    assert_eq!(index.files[0].rel_path, "a/note.md");
    let (_, all) = build_or_update_index(ws, "").unwrap();
    assert_eq!((all.total_files, all.reindexed_files), (2, 0));
}

#[test]
fn text_saved_by_older_windows_programs_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("old.txt"), b"La reclamaci\xf3n del cliente").unwrap();
    let (index, _) = build_or_update_index(dir.path().to_str().unwrap(), "").unwrap();
    let found = search_bm25(&index, "reclamacion", 1, 1000);
    assert!(found.contains("reclamación"), "{found}");
}
