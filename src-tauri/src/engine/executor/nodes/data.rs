//! The nodes that search knowledge and read, write, compare or transform documents and data.

use crate::engine::executor::graph_helpers::find_connected_model_node;
use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::parsing::transform_json;
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use crate::hardware::RuntimeBackendKind;
use crate::runtime::find_installed_binary;
use std::collections::HashMap;
use std::path::PathBuf;

pub(in crate::engine::executor) async fn run_external_rag_node(
    run_id: &str,
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    // The company's own search service, declared by the administrator in rag-collections.json.
    let iter = ctx.iteration;
    let name = node.text("collection", "");
    let query = ctx.render_template(&node.text("queryTemplate", "{{current_prompt}}"));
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
                node.number("topK", 5) as usize,
                node.number("maxChars", 6000) as usize,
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
            ctx.last.rag_context = content;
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
    let mode = node.text("mode", "hybrid");
    let subpath = node.text("subpath", "");
    let query_tpl = node.text("queryTemplate", "{{current_prompt}}");
    let query = ctx.render_template(&query_tpl);
    let top_k = node.number("topK", 5) as usize;
    let max_chars = node.number("maxChars", 6000) as usize;
    let mut embedding_model = node.text("embeddingModel", "");
    if embedding_model.trim().is_empty() {
        if let Some(model_node) = find_connected_model_node(graph, node_map, &node.id) {
            embedding_model = model_node.text("modelPath", "");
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
            ctx.last.rag_context = content;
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
    let path_a = ctx.render_template(&node.text("pathA", "").replace("{{run_id}}", run_id));
    let path_b = ctx.render_template(&node.text("pathB", "").replace("{{run_id}}", run_id));
    let context_lines = node.number("contextLines", 3) as usize;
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
    let source = node.text("sourceTemplate", "{{agent_output}}");
    let root = node.text("rootPointer", "");
    match transform_json(&ctx.render_template(&source), &root, node.setting("fields")) {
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
