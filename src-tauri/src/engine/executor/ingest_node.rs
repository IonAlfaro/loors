use super::*;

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
    use crate::engine::ingest::{self, Ingested};
    use crate::engine::research_store::Kind;
    let iter = ctx.iteration;
    let sources = crate::engine::verifier::lines_of(Some(&Value::String(
        ctx.render_template(&config_str(node, "sources", "")),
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
    let folder = config_str(node, "folder", ".loors/sources");
    let folder_path = match crate::engine::verifier::resolve_inside(&root, folder.trim()) {
        Ok(path) => path,
        Err(why) => {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Failed,
                format!("Knowledge Ingest: {why}"),
            )
        }
    };
    let allow_private = config_bool(node, "allowPrivateNetwork", false) || env_http_allow_private();
    let store = crate::engine::research_store::current();
    let (mut done, mut failed): (Vec<Ingested>, Vec<(String, String)>) = (Vec::new(), Vec::new());
    for source in sources.iter().take(50) {
        if cancel.load(Ordering::SeqCst) {
            return NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Knowledge Ingest stopped by the user.".into(),
            );
        }
        let fetched_at = ingest::now_rfc3339();
        let outcome: Result<(String, Option<String>, String, bool), String> =
            if ingest::is_url(source) {
                match crate::engine::verifier::fetch_page_unless_stopped(
                    source,
                    allow_private,
                    cancel,
                )
                .await
                {
                    Ok(html) => {
                        let text = ingest::clip(&ingest::readable_text(&html));
                        if text.trim().is_empty() {
                            Err("the page has no readable text".to_string())
                        } else {
                            let file = folder_path.join(format!("{}.md", ingest::short_id(source)));
                            let hash = ingest::sha256_hex(&text);
                            let changed =
                                ingest::previous_hash(&file).as_deref() != Some(hash.as_str());
                            let saved = if changed {
                                std::fs::create_dir_all(&folder_path)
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
                                    .map_err(|e| format!("could not save it: {e}"))
                            } else {
                                Ok(())
                            };
                            saved.map(|_| {
                                (
                                    file.strip_prefix(&root)
                                        .unwrap_or(&file)
                                        .to_string_lossy()
                                        .replace('\\', "/"),
                                    ingest::page_title(&html),
                                    text,
                                    changed,
                                )
                            })
                        }
                    }
                    Err(why) => Err(why),
                }
            } else {
                match crate::engine::verifier::resolve_inside(&root, source) {
                    Ok(file) if file.is_file() => std::fs::read(&file)
                        .map(|bytes| {
                            (
                                source.replace('\\', "/"),
                                None,
                                String::from_utf8_lossy(&bytes).into_owned(),
                                false,
                            )
                        })
                        .map_err(|e| format!("could not read it: {e}")),
                    Ok(_) => Err("no such file in the project".to_string()),
                    Err(why) => Err(why),
                }
            };
        match outcome {
            Ok((path, title, text, changed)) => {
                let key = ingest::source_key(source);
                let hash = ingest::sha256_hex(&text);
                if let Some(store) = &store {
                    let mut fields = serde_json::Map::new();
                    fields.insert(
                        if ingest::is_url(source) {
                            "url"
                        } else {
                            "path"
                        }
                        .into(),
                        Value::String(source.clone()),
                    );
                    fields.insert(
                        "text".into(),
                        Value::String(title.clone().unwrap_or_else(|| source.clone())),
                    );
                    fields.insert("saved_as".into(), Value::String(path.clone()));
                    fields.insert("sha256".into(), Value::String(hash.clone()));
                    if let Err(why) = store.record(Kind::Source, Some(&key), &node.id, fields) {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!(
                                "Knowledge Ingest: could not note {source} in the notebook: {why}"
                            ),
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
                done.push(Ingested {
                    source: source.clone(),
                    path,
                    key,
                    chars: text.chars().count(),
                    sha256: hash,
                    changed,
                });
            }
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
    if config_bool(node, "index", true) && !done.is_empty() {
        let (workspace, subpath) = (
            root.to_string_lossy().to_string(),
            folder.trim().to_string(),
        );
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
    ctx.last_custom_output = serde_json::json!({
        "ingested": done,
        "failed": failed.iter().map(|(source, why)| serde_json::json!({ "source": source, "why": why })).collect::<Vec<_>>(),
        "folder": folder.trim(),
    })
    .to_string();
    if done.is_empty() {
        ctx.last_stderr = failed
            .iter()
            .map(|(s, w)| format!("{s}: {w}"))
            .collect::<Vec<_>>()
            .join("\n");
        return NodeStepOutcome::Continue("error".into());
    }
    NodeStepOutcome::Continue("ok".into())
}

#[cfg(test)]
mod ingest_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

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
            Arc::new(Mutex::new(None)),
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buffer = [0u8; 2048];
                    let _ = socket.read(&mut buffer).await;
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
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

        let store = crate::engine::research_store::Store::new(
            crate::engine::research_store::campaign_dir(ws.path().to_str().unwrap(), "ing", "ing"),
        );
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
