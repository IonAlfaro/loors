//! The `knowledge_ingest` node: brings documents and pages into the knowledge folder.

use super::node_config::effective_workspace;
use super::NodeStepOutcome;
use crate::engine::ingest::{self, Ingested};
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use crate::outbound::private_network_allowed;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// One source read successfully: where it was saved, its title, text and whether it changed.
struct Fetched {
    path: String,
    title: Option<String>,
    text: String,
    changed: bool,
}

/// Where the sources are read from and saved to.
struct IngestSite<'a> {
    root: &'a Path,
    folder_path: &'a Path,
    allow_private: bool,
    cancel: &'a Arc<AtomicBool>,
}

impl IngestSite<'_> {
    /// Reads one source: a web page is saved as a document in the folder, a project file is read
    /// in place.
    async fn fetch(&self, source: &str) -> Result<Fetched, String> {
        if ingest::is_url(source) {
            self.fetch_page(source).await
        } else {
            self.read_project_file(source)
        }
    }

    async fn fetch_page(&self, source: &str) -> Result<Fetched, String> {
        let fetched_at = ingest::now_rfc3339();
        let body = crate::engine::verifier::fetch_bytes_unless_stopped(
            source,
            self.allow_private,
            self.cancel,
        )
        .await?;
        if body.starts_with(b"%PDF-") {
            return self.save_pdf(source, &body, &fetched_at).await;
        }
        let html = String::from_utf8_lossy(&body).into_owned();
        let text = ingest::clip(&ingest::readable_text(&html));
        if text.trim().is_empty() {
            return Err("the page has no readable text".to_string());
        }
        let file = self
            .folder_path
            .join(format!("{}.md", ingest::short_id(source)));
        let hash = ingest::sha256_hex(&text);
        let changed = ingest::previous_hash(&file).as_deref() != Some(hash.as_str());
        if changed {
            std::fs::create_dir_all(self.folder_path)
                .and_then(|_| {
                    std::fs::write(
                        &file,
                        ingest::document(
                            source,
                            ingest::page_title(&html).as_deref(),
                            &fetched_at,
                            &text,
                        ),
                    )
                })
                .map_err(|e| format!("could not save it: {e}"))?;
        }
        Ok(Fetched {
            path: file
                .strip_prefix(self.root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/"),
            title: ingest::page_title(&html),
            text,
            changed,
        })
    }

    /// A PDF is kept as downloaded (`<id>.pdf`) and its text, read like the Read Document node
    /// does (with OCR for scanned pages), is saved next to it as `<id>.md`.
    async fn save_pdf(
        &self,
        source: &str,
        body: &[u8],
        fetched_at: &str,
    ) -> Result<Fetched, String> {
        let id = ingest::short_id(source);
        let pdf = self.folder_path.join(format!("{id}.pdf"));
        let file = self.folder_path.join(format!("{id}.md"));
        std::fs::create_dir_all(self.folder_path)
            .and_then(|_| std::fs::write(&pdf, body))
            .map_err(|e| format!("could not save it: {e}"))?;
        let text = ingest::clip(&crate::tools::docs::read_document_or_text(&pdf).await?);
        if text.trim().is_empty() {
            return Err("the PDF has no readable text".to_string());
        }
        let hash = ingest::sha256_hex(&text);
        let changed = ingest::previous_hash(&file).as_deref() != Some(hash.as_str());
        if changed {
            std::fs::write(&file, ingest::document(source, None, fetched_at, &text))
                .map_err(|e| format!("could not save it: {e}"))?;
        }
        Ok(Fetched {
            path: file
                .strip_prefix(self.root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/"),
            title: None,
            text,
            changed,
        })
    }

    fn read_project_file(&self, source: &str) -> Result<Fetched, String> {
        match crate::engine::verifier::resolve_inside(self.root, source) {
            Ok(file) if file.is_file() => std::fs::read(&file)
                .map(|bytes| Fetched {
                    path: source.replace('\\', "/"),
                    title: None,
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    changed: false,
                })
                .map_err(|e| format!("could not read it: {e}")),
            Ok(_) => Err("no such file in the project".to_string()),
            Err(why) => Err(why),
        }
    }
}

/// The `knowledge_ingest` node (see `engine::ingest`): saves web pages as text in a folder of the
/// project, notes each one as a `source` in the research notebook and refreshes the knowledge
/// index over that folder. Sources that cannot be fetched are listed in the output; the node
/// leaves by `error` only when none could be ingested.
pub(super) async fn run_ingest_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let sources = crate::engine::verifier::lines_of(Some(&Value::String(
        ctx.render_template(&node.text("sources", "")),
    )));
    if sources.is_empty() {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Knowledge Ingest has no sources (one web address or project file per line).".into(),
        );
    }
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = match Path::new(if ws.trim().is_empty() {
        "."
    } else {
        ws.as_str()
    })
    .canonicalize()
    {
        Ok(root) if root.is_dir() => root,
        _ => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Failed,
                "Knowledge Ingest: the workspace does not exist.".into(),
            )
        }
    };
    let folder = node.text("folder", ".loors/sources");
    let folder_path = match crate::engine::verifier::resolve_inside(&root, folder.trim()) {
        Ok(path) => path,
        Err(why) => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Failed,
                format!("Knowledge Ingest: {why}"),
            )
        }
    };
    let site = IngestSite {
        root: &root,
        folder_path: &folder_path,
        allow_private: private_network_allowed(node.flag("allowPrivateNetwork", false)),
        cancel,
    };
    let store = crate::research_store::current();
    let (mut done, mut failed): (Vec<Ingested>, Vec<(String, String)>) = (Vec::new(), Vec::new());
    for source in sources.iter().take(50) {
        if cancel.load(Ordering::SeqCst) {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Knowledge Ingest stopped by the user.".into(),
            );
        }
        match site.fetch(source).await {
            Ok(fetched) => done.push(note_ingested(
                source,
                fetched,
                store.as_deref(),
                &node.id,
                iter,
                log,
            )),
            Err(why) => {
                log(
                    iter,
                    LogStreamKind::Stderr,
                    format!("Knowledge Ingest: {source}: {why}"),
                );
                failed.push((source.clone(), why));
            }
        }
    }
    if node.flag("index", true) && !done.is_empty() {
        refresh_knowledge_index(&root, folder.trim(), iter, log).await;
    }
    ctx.last.custom_output = serde_json::json!({
        "ingested": done,
        "failed": failed.iter().map(|(source, why)| serde_json::json!({ "source": source, "why": why })).collect::<Vec<_>>(),
        "folder": folder.trim(),
    })
    .to_string();
    if done.is_empty() {
        ctx.last.stderr = failed
            .iter()
            .map(|(s, w)| format!("{s}: {w}"))
            .collect::<Vec<_>>()
            .join("\n");
        return NodeStepOutcome::Continue("error".into());
    }
    NodeStepOutcome::Continue("ok".into())
}

/// Notes a fetched source in the research notebook and logs it.
fn note_ingested(
    source: &str,
    fetched: Fetched,
    store: Option<&crate::research_store::Store>,
    node_id: &str,
    iter: u32,
    log: &impl Fn(u32, LogStreamKind, String),
) -> Ingested {
    use crate::research_store::Kind;
    let Fetched {
        path,
        title,
        text,
        changed,
    } = fetched;
    let key = ingest::source_key(source);
    let hash = ingest::sha256_hex(&text);
    if let Some(store) = store {
        let mut fields = serde_json::Map::new();
        fields.insert(
            if ingest::is_url(source) {
                "url"
            } else {
                "path"
            }
            .into(),
            Value::String(source.to_string()),
        );
        fields.insert(
            "text".into(),
            Value::String(title.unwrap_or_else(|| source.to_string())),
        );
        fields.insert("saved_as".into(), Value::String(path.clone()));
        fields.insert("sha256".into(), Value::String(hash.clone()));
        if let Err(why) = store.record(Kind::Source, Some(&key), node_id, fields) {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Knowledge Ingest: could not note {source} in the notebook: {why}"),
            );
        }
    }
    log(
        iter,
        LogStreamKind::System,
        format!(
            "Ingested {source} ({} characters{}).",
            text.chars().count(),
            if changed { "" } else { ", unchanged" }
        ),
    );
    Ingested {
        source: source.to_string(),
        path,
        key,
        chars: text.chars().count(),
        sha256: hash,
        changed,
    }
}

/// Refreshes the knowledge index over the ingest folder, logging how it went.
async fn refresh_knowledge_index(
    root: &Path,
    folder: &str,
    iter: u32,
    log: &impl Fn(u32, LogStreamKind, String),
) {
    let (workspace, subpath) = (root.to_string_lossy().to_string(), folder.to_string());
    match tokio::task::spawn_blocking(move || {
        crate::knowledge::build_or_update_index(&workspace, &subpath)
    })
    .await
    {
        Ok(Ok((_, stats))) => log(
            iter,
            LogStreamKind::System,
            format!(
                "Knowledge index: {} files, {} chunks.",
                stats.total_files, stats.total_chunks
            ),
        ),
        Ok(Err(why)) => log(
            iter,
            LogStreamKind::Stderr,
            format!("Knowledge index not refreshed: {why}"),
        ),
        Err(_) => {}
    }
}

#[cfg(test)]
mod ingest_node_tests {
    use super::*;
    use crate::engine::executor::execute_graph;
    use crate::engine::types::GraphNodeData;
    use crate::engine::types::{EngineEvent, GraphEdge};
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use serde_json::json;
    use std::sync::Mutex;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}-{port}-{target}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::default(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    /// Serves one fixed page on a local port until the test ends.
    async fn serve(body: &'static str) -> u16 {
        serve_bytes(body.as_bytes().to_vec(), "text/html").await
    }

    async fn serve_bytes(body: Vec<u8>, content_type: &'static str) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 2048];
                    let _ = socket.read(&mut buffer).await;
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        port
    }

    fn graph(ws: &Path, sources: &str, allow_private: bool) -> WorkflowGraph {
        WorkflowGraph {
            name: "ingest".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws, "prompt": "go", "researchCampaign": "ing"}),
                ),
                node(
                    "ing",
                    "knowledge_ingest",
                    json!({"sources": sources, "allowPrivateNetwork": allow_private}),
                ),
                node(
                    "done",
                    "output",
                    json!({"labelTemplate": "ok {{node:ing}}"}),
                ),
                node(
                    "none",
                    "output",
                    json!({"labelTemplate": "none {{stderr}}"}),
                ),
            ],
            edges: vec![
                edge("in", "exec", "ing"),
                edge("ing", "ok", "done"),
                edge("ing", "error", "none"),
            ],
        }
    }

    #[tokio::test]
    async fn a_page_is_saved_with_its_origin_and_noted_as_a_source() {
        let ws = tempfile::tempdir().unwrap();
        let port = serve("<html><head><title>On primes</title></head><body><p>There are infinitely many primes.</p></body></html>").await;
        std::fs::write(ws.path().join("notes.md"), "my notes").unwrap();
        let url = format!("http://127.0.0.1:{port}/primes");
        let sources = format!("{url}\nnotes.md\nmissing.md");
        let (outcome, summary) = run(graph(ws.path(), &sources, true), "ingest-1").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(summary.starts_with("ok "), "{summary}");
        assert!(
            summary.contains("missing.md") && summary.contains("no such file"),
            "the failure is listed: {summary}"
        );

        let saved = std::fs::read_dir(ws.path().join(".loors/sources"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let text = std::fs::read_to_string(&saved).unwrap();
        assert!(
            text.contains(&format!("source: {url}"))
                && text.contains("title: On primes")
                && text.contains("infinitely many primes."),
            "{text}"
        );

        let store = crate::research_store::Store::new(crate::research_store::campaign_dir(
            ws.path().to_str().unwrap(),
            "ing",
            "ing",
        ));
        let digest = store.search("primes", 10).join("\n");
        assert!(
            digest.contains("source ["),
            "the page is in the notebook: {digest}"
        );
        assert!(
            store.search("notes.md", 10).join("\n").contains("source ["),
            "so is the project file"
        );

        // The same page again changes nothing.
        let (_, again) = run(graph(ws.path(), &url, true), "ingest-2").await;
        assert!(again.contains("\"changed\":false"), "{again}");
    }

    #[tokio::test]
    async fn a_pdf_is_kept_and_its_text_saved_next_to_it() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_str().unwrap();
        let report = json!({"title": "Prime paper", "sections": [{"heading": "Result", "paragraphs": ["There are infinitely many primes."]}]});
        crate::tools::report::create_report(ws_str, "paper.pdf", "pdf", report)
            .await
            .unwrap();
        let bytes = std::fs::read(ws.path().join("paper.pdf")).unwrap();
        let port = serve_bytes(bytes, "application/pdf").await;
        let url = format!("http://127.0.0.1:{port}/paper.pdf");
        let (outcome, summary) = run(graph(ws.path(), &url, true), "ingest-pdf").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(summary.starts_with("ok "), "{summary}");
        let folder = ws.path().join(".loors/sources");
        let names: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().any(|n| n.ends_with(".pdf")), "{names:?}");
        let md = names
            .iter()
            .find(|n| n.ends_with(".md"))
            .expect("text saved");
        let text = std::fs::read_to_string(folder.join(md)).unwrap();
        assert!(
            text.contains(&format!("source: {url}")) && text.contains("infinitely many primes"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn private_addresses_are_refused_unless_allowed_and_no_sources_means_error() {
        let ws = tempfile::tempdir().unwrap();
        let port = serve("<p>secret</p>").await;
        let (outcome, summary) = run(
            graph(ws.path(), &format!("http://127.0.0.1:{port}/x"), false),
            "ingest-3",
        )
        .await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(
            summary.starts_with("none "),
            "nothing could be ingested, so `error`: {summary}"
        );
        assert!(!ws.path().join(".loors/sources").exists());
        let (empty, why) = run(graph(ws.path(), "  ", false), "ingest-4").await;
        assert!(
            matches!(empty, RunOutcomeKind::Completed) && why.contains("no sources"),
            "a failed node follows its error edge: {why}"
        );
    }
}
