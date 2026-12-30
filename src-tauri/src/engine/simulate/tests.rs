use super::*;
use serde_json::json;

fn graph(extra: serde_json::Value) -> WorkflowGraph {
    serde_json::from_value(json!({
        "name": "t",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": ".", "prompt": "hi"}}},
            {"id": "mail", "data": {"kind": "http_request", "title": "Call", "config": {"url": "https://erp/{{prompt}}", "method": "POST"}}},
            extra,
            {"id": "done", "data": {"kind": "output", "title": "Done", "config": {"label": "finished"}}}
        ],
        "edges": [
            {"id": "1", "source": "in", "target": "mail"},
            {"id": "2", "source": "mail", "sourceHandle": "ok", "target": "done"}
        ]
    }))
    .unwrap()
}

#[tokio::test]
async fn a_rehearsal_lists_the_request_and_sends_nothing() {
    let seen = simulate(graph(
        json!({"id": "x", "data": {"kind": "output", "title": "Spare", "config": {}}}),
    ))
    .await
    .unwrap();
    assert_eq!(seen.outcome, "completed", "{}", seen.summary);
    assert_eq!(seen.calls.len(), 1);
    assert_eq!(seen.calls[0].kind, NodeKind::HttpRequest);
    assert!(serde_json::Value::Object(seen.calls[0].summary.clone())
        .to_string()
        .contains("https://erp/hi"));
}

#[tokio::test]
async fn a_swarm_stops_the_rehearsal_before_it_starts() {
    let swarm = json!({"id": "s", "data": {"kind": "swarm", "title": "Team", "config": {}}});
    let found = unsimulated(&graph(swarm.clone()));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].node_id, "s");
    let err = simulate(graph(swarm)).await.unwrap_err();
    assert!(
        err.contains("Team") && err.contains("cannot be simulated"),
        "{err}"
    );
}

#[test]
fn a_swarm_inside_a_sub_workflow_is_found() {
    let inner = graph(json!({"id": "s", "data": {"kind": "swarm", "title": "Team", "config": {}}}));
    let outer = graph(
        json!({"id": "sub", "data": {"kind": "subgraph", "title": "Inner", "config": {"workflowGraph": inner}}}),
    );
    let found = unsimulated(&outer);
    assert_eq!(
        found.iter().map(|f| f.node_id.as_str()).collect::<Vec<_>>(),
        ["s"]
    );
    let missing = graph(
        json!({"id": "sub", "data": {"kind": "subgraph", "title": "Inner", "config": {"workflowPath": "nope.loors.json"}}}),
    );
    assert!(unsimulated(&missing)[0].reason.contains("cannot be read"));
}

#[tokio::test]
async fn the_request_of_a_sub_workflow_is_held_back_too() {
    let inner =
        graph(json!({"id": "x", "data": {"kind": "output", "title": "Spare", "config": {}}}));
    let outer: WorkflowGraph = serde_json::from_value(json!({
        "name": "o",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": ".", "prompt": "hi"}}},
            {"id": "sub", "data": {"kind": "subgraph", "title": "Inner", "config": {"workflowGraph": inner}}}
        ],
        "edges": [{"id": "1", "source": "in", "target": "sub"}]
    }))
    .unwrap();
    let seen = simulate(outer).await.unwrap();
    assert!(
        seen.calls.iter().any(|c| c.kind == NodeKind::HttpRequest),
        "{:?} {}",
        seen.calls,
        seen.summary
    );
    assert!(seen.calls.iter().all(|c| !c.from_fixture));
}

#[tokio::test]
async fn a_rehearsal_leaves_the_workspace_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_str().unwrap();
    std::fs::write(dir.path().join("notes.md"), "hello").unwrap();
    let flow: WorkflowGraph = serde_json::from_value(json!({
        "name": "w",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": ws, "prompt": "hi"}}},
            {"id": "find", "data": {"kind": "knowledge_rag", "title": "Search", "config": {}}},
            {"id": "note", "data": {"kind": "research_state", "title": "Note", "config": {"op": "record", "kind": "claim", "key": "c", "text": "t"}}},
            {"id": "split", "data": {"kind": "parallel_fanout", "title": "Split", "config": {}}},
            {"id": "call", "data": {"kind": "http_request", "title": "Call", "config": {"url": "https://erp", "method": "POST"}}}
        ],
        "edges": [
            {"id": "1", "source": "in", "target": "find"},
            {"id": "2", "source": "find", "target": "note"},
            {"id": "3", "source": "note", "target": "split"},
            {"id": "4", "source": "split", "sourceHandle": "branch_a", "target": "call"}
        ]
    }))
    .unwrap();
    let seen = simulate(flow).await.unwrap();
    let kinds: Vec<&str> = seen.calls.iter().map(|c| c.kind.as_str()).collect();
    // The branch ran although this folder is not a repository: no worktree was asked for.
    assert_eq!(
        kinds,
        ["knowledge_rag", "research_state", "http_request"],
        "{}",
        seen.summary
    );
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["notes.md"]);
}
