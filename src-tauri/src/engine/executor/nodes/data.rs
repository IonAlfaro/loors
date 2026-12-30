//! The nodes that search knowledge and read, write, compare or transform documents and data.

use super::*;

pub(in crate::engine::executor) async fn run_external_rag_node(
    run_id: &str,
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    // The company's own search service, declared by the administrator in rag-collections.json.
    let iter = ctx.iteration;
    let name = config_str(node, "collection", "");
    let query = ctx.render_template(&config_str(node, "queryTemplate", "{{current_prompt}}"));
    let principal = crate::runstore::with_current(|store| store.run_starter(run_id))
        .and_then(Result::ok)
        .flatten()
        .unwrap_or_else(|| "local".to_string());
    let found = match crate::knowledge::external::load_collection(name.trim()) {
        Ok(collection) => {
            crate::knowledge::external::search(
                &collection,
                &principal,
                &query,
                config_u64(node, "topK", 5) as usize,
                config_u64(node, "maxChars", 6000) as usize,
            )
            .await
        }
        Err(err) => Err(err),
    };
    match found {
        Ok(content) => {
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Knowledge Search (external '{}'): {} chars available in {{{{rag_context}}}}.",
                    name.trim(),
                    content.len()
                ),
            );
            ctx.last_rag_context = content;
            NodeStepOutcome::Continue("exec".to_string())
        }
        Err(err) => {
            log(iter, LogStreamKind::Stderr, err.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
        }
    }
}

pub(in crate::engine::executor) async fn run_rag_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let mode = config_str(node, "mode", "hybrid");
    let subpath = config_str(node, "subpath", "");
    let query_tpl = config_str(node, "queryTemplate", "{{current_prompt}}");
    let query = ctx.render_template(&query_tpl);
    let top_k = config_u64(node, "topK", 5) as usize;
    let max_chars = config_u64(node, "maxChars", 6000) as usize;
    let mut embedding_model = config_str(node, "embeddingModel", "");
    if embedding_model.trim().is_empty() {
        if let Some(model_node) = find_connected_model_node(graph, node_map, &node.id) {
            embedding_model = config_str(model_node, "modelPath", "");
        }
    }
    let llama_bin = find_installed_binary(backend.clone()).map(|rt| PathBuf::from(rt.binary_path));
    let node_ws = effective_workspace(graph, node_map, node, ctx);
    let iter = ctx.iteration;

    match crate::knowledge::query_knowledge_with_embeddings(crate::knowledge::KnowledgeQuery {
        workspace: &node_ws,
        subpath: &subpath,
        mode: &mode,
        query: &query,
        top_k,
        max_chars,
        embedding_model: (!embedding_model.trim().is_empty()).then_some(embedding_model.trim()),
        llama_bin: llama_bin.as_deref(),
    })
    .await
    {
        Ok((content, stats)) => {
            let chars = content.len();
            ctx.last_rag_context = content;
            log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Knowledge Search ({mode}): {} files ({} reindexed, {} chunks) -> {} chars available in {{{{rag_context}}}}.",
                            stats.total_files, stats.reindexed_files, stats.total_chunks, chars
                        ),
                    );
            NodeStepOutcome::Continue("exec".to_string())
        }
        Err(err) => {
            log(iter, LogStreamKind::Stderr, err.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
        }
    }
}

pub(in crate::engine::executor) async fn run_document_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let workspace = effective_workspace(graph, node_map, node, ctx);
    let result = crate::engine::document_nodes::execute(node, &workspace, run_id, ctx).await;
    match result {
        Ok(output) => {
            ctx.node_outputs.insert(node.id.clone(), output.clone());
            ctx.node_outputs.insert(node.data.title.clone(), output);
            NodeStepOutcome::Continue("exec".into())
        }
        Err(error) => {
            log(ctx.iteration, LogStreamKind::Stderr, error.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, error)
        }
    }
}

pub(in crate::engine::executor) async fn run_compare_documents_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let workspace = effective_workspace(graph, node_map, node, ctx);
    let path_a = ctx.render_template(&config_str(node, "pathA", "").replace("{{run_id}}", run_id));
    let path_b = ctx.render_template(&config_str(node, "pathB", "").replace("{{run_id}}", run_id));
    let context_lines = config_u64(node, "contextLines", 3) as usize;
    let iter = ctx.iteration;
    match crate::tools::docs::compare_documents_in_workspace(
        &workspace,
        &path_a,
        &path_b,
        context_lines,
    )
    .await
    {
        Ok(diff_text) => {
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Compare Documents ('{}' vs '{}'): {} characters written to {{{{node:{}}}}}.",
                    path_a.trim(),
                    path_b.trim(),
                    diff_text.len(),
                    node.id
                ),
            );
            if ctx.current_prompt.trim().is_empty() {
                ctx.current_prompt = diff_text.clone();
            }
            ctx.node_outputs.insert(node.id.clone(), diff_text.clone());
            ctx.node_outputs.insert(node.data.title.clone(), diff_text);
            NodeStepOutcome::Continue("exec".into())
        }
        Err(error) => {
            log(iter, LogStreamKind::Stderr, error.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, error)
        }
    }
}

pub(in crate::engine::executor) fn run_data_transform_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let source = config_str(node, "sourceTemplate", "{{agent_output}}");
    let root = config_str(node, "rootPointer", "");
    match transform_json(
        &ctx.render_template(&source),
        &root,
        node.data.config.get("fields"),
    ) {
        Ok(output) => {
            ctx.node_outputs.insert(node.id.clone(), output.clone());
            ctx.node_outputs.insert(node.data.title.clone(), output);
            NodeStepOutcome::Continue("exec".into())
        }
        Err(error) => {
            let message = format!("Transform Data: {error}");
            log(ctx.iteration, LogStreamKind::Stderr, message.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, message)
        }
    }
}
