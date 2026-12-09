//! Tools that let an agent keep a research notebook while it works (`engine::research_store`).
//!
//! `research_record` writes a claim, evidence, source, dead end or question; `research_recall`
//! reads the notebook back (a summary, what is open, what was already ruled out, a search).
//! They only work inside a workflow run, which owns the store; there is no store in a plain chat.
//! An agent cannot write scores or the engine's reserved keys: see `Store::record`.
use super::ToolResult;
use crate::engine::research_store::{self, kind_name, Kind};
use serde_json::{json, Map, Value};

/// Fields a record may carry, all text.
const FIELDS: &[&str] = &[
    "text", "status", "claim", "stance", "why", "source", "url", "path",
];

pub fn record_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "research_record",
            "description": "Write to the shared research notebook of this run. Record every hypothesis (claim), the evidence for or against it, where something came from (source), approaches you tried and dropped (dead_end) and open questions. Other steps and parallel branches read it, so write what you would want to know if you started over. Without `key` a new entry is created; with the key of an existing entry only the fields you give are updated.",
            "parameters": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["claim", "evidence", "source", "dead_end", "question"], "description": "What you are recording" },
                    "key": { "type": "string", "description": "Name of the entry (optional for a new one; give it to update one)" },
                    "text": { "type": "string", "description": "The statement, finding, question or approach, in a sentence or two" },
                    "status": { "type": "string", "description": "claim: open, supported or refuted. question: open or answered" },
                    "claim": { "type": "string", "description": "evidence only: the key of the claim it is about" },
                    "stance": { "type": "string", "enum": ["supports", "refutes", "neutral"], "description": "evidence only" },
                    "why": { "type": "string", "description": "dead_end only: why it was dropped" },
                    "source": { "type": "string", "description": "evidence only: the key of a source or a URL it comes from" },
                    "url": { "type": "string", "description": "source only" },
                    "path": { "type": "string", "description": "source only: a file in the workspace" }
                },
                "required": ["kind"]
            }
        }
    })
}

pub fn recall_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "research_recall",
            "description": "Read the shared research notebook. Use it before starting a line of work, to see what is already claimed, proven or ruled out.",
            "parameters": {
                "type": "object",
                "properties": {
                    "view": { "type": "string", "enum": ["digest", "open_claims", "dead_ends", "search", "entry"], "description": "digest (default): a summary with open work first. open_claims. dead_ends: approaches already dropped. search: entries containing `query`. entry: one entry in full (`kind` and `key`)" },
                    "query": { "type": "string", "description": "for view=search" },
                    "kind": { "type": "string", "description": "for view=entry" },
                    "key": { "type": "string", "description": "for view=entry" },
                    "chars": { "type": "integer", "description": "for view=digest: size limit (default 4000)" }
                }
            }
        }
    })
}

pub fn run(name: &str, args: &Value) -> ToolResult {
    let Some(store) = research_store::current() else {
        return ToolResult::failed("The research notebook only exists inside a workflow run.");
    };
    match name {
        "research_record" => {
            let Some(kind) = args
                .get("kind")
                .and_then(Value::as_str)
                .and_then(Kind::parse)
            else {
                return ToolResult::failed(
                    "`kind` must be claim, evidence, source, dead_end or question.",
                );
            };
            let mut fields = Map::new();
            for field in FIELDS {
                if let Some(text) = args
                    .get(*field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    fields.insert((*field).to_string(), Value::String(text.to_string()));
                }
            }
            match store.record(kind, args.get("key").and_then(Value::as_str), "agent", fields) {
                Ok(done) => ToolResult::success(json!({ "recorded": { "kind": kind_name(done.kind), "key": done.key, "changed": done.changed } }).to_string()),
                Err(why) => ToolResult::failed(why),
            }
        }
        "research_recall" => {
            let view = args.get("view").and_then(Value::as_str).unwrap_or("digest");
            let empty = |text: String| {
                if text.trim().is_empty() {
                    "(nothing recorded yet)".to_string()
                } else {
                    text
                }
            };
            match view {
                "digest" => {
                    let chars = args
                        .get("chars")
                        .and_then(Value::as_u64)
                        .unwrap_or(4000)
                        .clamp(200, 20_000) as usize;
                    ToolResult::success(empty(store.digest(chars)))
                }
                "open_claims" => ToolResult::success(empty(store.open_claims())),
                "dead_ends" => ToolResult::success(empty(store.dead_ends())),
                "search" => {
                    let query = args
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if query.trim().is_empty() {
                        return ToolResult::failed("view=search needs a `query`.");
                    }
                    let found = store.search(query, 20);
                    ToolResult::success(if found.is_empty() {
                        "(no matches)".to_string()
                    } else {
                        found.join("\n")
                    })
                }
                "entry" => {
                    let kind = args
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(Kind::parse);
                    let key = args.get("key").and_then(Value::as_str).unwrap_or_default();
                    match kind.and_then(|k| store.entry_json(k, key)) {
                        Some(entry) => ToolResult::success(entry.to_string()),
                        None => ToolResult::failed(
                            "No such entry: give a valid `kind` and the `key` of an existing one.",
                        ),
                    }
                }
                other => ToolResult::failed(format!("Unknown view '{other}'.")),
            }
        }
        _ => ToolResult::failed("Unknown research tool."),
    }
}

/// Whether a workspace-relative path points into a research store (`.loors/research/...`).
/// The file tools refuse to change those files: the store holds scores and the baselines that
/// verifiers compare against, which an agent must not be able to rewrite.
pub fn is_store_path(rel: &str) -> bool {
    let parts: Vec<String> = rel
        .replace('\\', "/")
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_lowercase)
        .collect();
    parts
        .windows(2)
        .any(|w| w[0] == ".loors" && w[1] == "research")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn args(value: Value) -> Value {
        value
    }

    #[tokio::test]
    async fn an_agent_keeps_a_notebook_and_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(research_store::Store::new(dir.path().join("r")));
        research_store::scope(store, async {
            let claim = run("research_record", &args(json!({"kind": "claim", "text": "n is prime"})));
            assert!(claim.output.contains("\"key\":\"c1\"") && claim.output.contains("\"changed\":true"), "{claim:?}");
            let evidence = run("research_record", &args(json!({"kind": "evidence", "claim": "c1", "text": "tested up to 1e6", "stance": "supports"})));
            assert!(evidence.output.contains("\"key\":\"e1\""), "{evidence:?}");
            let again = run("research_record", &args(json!({"kind": "claim", "key": "c1", "text": "n is prime"})));
            assert!(again.output.contains("\"changed\":false"), "a repeated write changes nothing: {again:?}");
            run("research_record", &args(json!({"kind": "dead_end", "text": "trial division", "why": "too slow"})));
            run("research_record", &args(json!({"kind": "claim", "key": "c1", "status": "Supported"})));

            let digest = run("research_recall", &args(json!({}))).output;
            assert!(digest.contains("Dead ends") && digest.contains("why: too slow") && digest.contains("(supported, 1 evidence)"), "{digest}");
            assert!(run("research_recall", &args(json!({"view": "open_claims"}))).output.contains("nothing recorded"), "the claim is settled now");
            assert!(run("research_recall", &args(json!({"view": "search", "query": "DIVISION"}))).output.contains("dead_end [d1]"));
            assert!(run("research_recall", &args(json!({"view": "entry", "kind": "claim", "key": "c1"}))).output.contains("\"status\":\"supported\""));
            assert!(run("research_recall", &args(json!({"view": "entry", "kind": "claim", "key": "zzz"}))).error.is_some());
            assert!(run("research_recall", &args(json!({"view": "search"}))).error.is_some());
        })
        .await;
    }

    #[tokio::test]
    async fn bad_records_say_what_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(research_store::Store::new(dir.path().join("r")));
        research_store::scope(store, async {
            let error = |a: Value| {
                run("research_record", &a)
                    .error
                    .unwrap_or_else(|| "no error".into())
            };
            assert!(error(json!({"kind": "nope"})).contains("`kind` must be"));
            assert!(error(json!({"kind": "claim"})).contains("needs its `text`"));
            assert!(
                error(json!({"kind": "claim", "text": "x", "status": "proven"}))
                    .contains("must be one of")
            );
            assert!(error(json!({"kind": "evidence", "text": "x"})).contains("which claim"));
            assert!(
                error(json!({"kind": "evidence", "text": "x", "claim": "c9"}))
                    .contains("no claim 'c9'")
            );
            assert!(error(json!({"kind": "source"})).contains("`url` or a `path`"));
            assert!(
                error(json!({"kind": "score", "key": "a#1", "text": "x"}))
                    .contains("written by verifiers"),
                "an agent cannot grade itself"
            );
            assert!(error(
                json!({"kind": "source", "key": "baseline:default", "url": "https://x"})
            )
            .contains("reserved"));
        })
        .await;
    }

    #[tokio::test]
    async fn without_a_run_there_is_no_notebook() {
        let result = run("research_recall", &json!({}));
        assert!(result.error.unwrap().contains("inside a workflow run"));
    }

    #[test]
    fn the_research_folder_is_recognised_however_it_is_written() {
        for yes in [
            ".loors/research/run-1/events.jsonl",
            "./.loors/research",
            ".LOORS\\Research\\x",
            "a/.loors/research/b",
        ] {
            assert!(is_store_path(yes), "{yes}");
        }
        for no in [
            ".loors/pages/x.png",
            "research/notes.md",
            ".loors",
            "src/.loors-research/a",
        ] {
            assert!(!is_store_path(no), "{no}");
        }
    }

    #[test]
    fn the_definitions_are_well_formed() {
        for def in [record_definition(), recall_definition()] {
            assert_eq!(def["type"], "function");
            assert!(def["function"]["name"]
                .as_str()
                .unwrap()
                .starts_with("research_"));
            assert_eq!(def["function"]["parameters"]["type"], "object");
        }
    }
}
