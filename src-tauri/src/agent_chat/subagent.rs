use super::*;

pub(super) struct SubagentReport {
    pub(super) completed: bool,
    pub(super) text: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_subagent_loop(
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    role: &str,
    task: &str,
    max_steps: usize,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
    state: &AgentTurnState,
) -> SubagentReport {
    let strict_isolation = crate::tools::commands::isolated_tools_required();
    if strict_isolation && !cfg!(target_os = "linux") {
        return SubagentReport { completed: false, text: format!("[Subagent: {role}] Independent workspace verification unavailable under strict isolation on this platform.") };
    }
    let ro_names: Vec<String> = READONLY_TOOLS
        .iter()
        .filter(|&&name| !strict_isolation || isolated_subagent_tool_allowed(name))
        .filter(|&&name| {
            role != "verifier"
                || !matches!(
                    name,
                    "compare_documents" | "binary_inspect" | "web_search" | "fetch_url"
                )
        })
        .map(|s| s.to_string())
        .collect();
    let mut sub_tools = tool_definitions(&ro_names);
    if rag_index.is_some() {
        sub_tools.push(json!({
            "type": "function",
            "function": {
                "name": "search_knowledge",
                "description": "Search local RAG BM25 index.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "top_k": { "type": "integer" }
                    },
                    "required": ["query"]
                }
            }
        }));
        sub_tools.push(json!({
            "type": "function",
            "function": {
                "name": "knowledge_tree",
                "description": "List repository files and symbols.",
                "parameters": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } }
                }
            }
        }));
    }

    let mut messages = vec![
        ChatMessage {
            role: "system".to_string(),
            content: Some(format!(
                "You are an isolated read-only subagent ({role}) working in workspace '{workspace}'. \
                 Use your tools to investigate thoroughly and return a concise, factual report with exact file paths and line numbers."
            )),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
        },
        ChatMessage {
            role: "user".to_string(),
            content: Some(task.to_string()),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
        },
    ];

    let mut final_reply = String::new();
    let capacity = state.context_capacity.load(Ordering::Relaxed);
    let tool_bytes = chat_tool_bytes(&sub_tools);
    let output_limit = if capacity == 0 {
        2048
    } else {
        (capacity / 4).clamp(1, 2048)
    };
    let sub_reasoning = match state
        .reasoning_effort
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("off" | "none") => Some("off".to_string()),
        _ if port.is_some() => Some("low".to_string()),
        _ => None,
    };

    for _step in 0..max_steps {
        if cancel.load(Ordering::SeqCst) {
            return SubagentReport {
                completed: false,
                text: format!("[Subagent: {role}] Cancelled."),
            };
        }
        if !state.reserve_inference() {
            return SubagentReport {
                completed: false,
                text: format!("[Subagent: {role}] Global inference budget exhausted."),
            };
        }
        let mut projected = messages.clone();
        context::deduplicate_file_reads(&mut projected);
        let mut max_tokens = output_limit;
        if capacity > 0 {
            let target = capacity.saturating_sub(output_limit);
            projected = context::trim_tool_exchanges(
                &projected,
                chat_prompt_tokens(&projected, tool_bytes),
                target as usize,
            );
            compact_local_agent_messages(&mut projected, tool_bytes, target);
            let used = if let Some(port) = port {
                llama
                    .count_chat_prompt(
                        port,
                        &projected,
                        &sub_tools,
                        sub_reasoning.as_deref(),
                        Some(cancel),
                    )
                    .await
                    .ok()
                    .flatten()
                    .map(|tokens| tokens as usize)
            } else {
                None
            }
            .unwrap_or_else(|| chat_prompt_tokens(&projected, tool_bytes));
            if used >= capacity as usize {
                return SubagentReport {
                    completed: false,
                    text: format!("[Subagent: {role}] Context exhausted."),
                };
            }
            max_tokens = max_tokens.min(capacity - used as u32);
        }
        let req = ChatRequest {
            messages: projected,
            tools: sub_tools.clone(),
            temperature: 0.2,
            top_p: Some(0.95),
            max_tokens: Some(max_tokens),
            min_p: None,
            repeat_penalty: None,
            seed: None,
            reasoning_effort: sub_reasoning.clone(),
        };
        let res = if let Some(p) = port {
            llama.chat_stream(p, req, Some(cancel), |_, _| {}).await
        } else {
            crate::inference::cloud::chat_stream_cloud(model_path, req, Some(cancel), |_, _| {})
                .await
        };

        if cancel.load(Ordering::SeqCst) {
            return SubagentReport {
                completed: false,
                text: format!("[Subagent: {role}] Cancelled."),
            };
        }
        let resp = match res {
            Ok(r) => r,
            Err(e) => {
                return SubagentReport {
                    completed: false,
                    text: format!("[Subagent: {role}] Error: {e}"),
                }
            }
        };

        if resp.finish_reason.as_deref() == Some("length") {
            return SubagentReport {
                completed: false,
                text: format!("[Subagent: {role}] Truncated response."),
            };
        }
        let mut tcs = resp.tool_calls.clone();
        if tcs.is_empty() && resp.content.contains("<tool_call>") {
            tcs = parse_inline_tool_calls(&resp.content);
        }
        if tcs.is_empty() {
            final_reply = resp.content;
            break;
        }

        messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: if resp.content.is_empty() {
                None
            } else {
                Some(resp.content)
            },
            tool_calls: Some(tcs.clone()),
            tool_call_id: None,
            image_paths: Vec::new(),
        });

        for tc in tcs {
            if cancel.load(Ordering::SeqCst) {
                return SubagentReport {
                    completed: false,
                    text: format!("[Subagent: {role}] Cancelled."),
                };
            }
            if (strict_isolation && !isolated_subagent_tool_allowed(&tc.function.name))
                || (!READONLY_TOOLS.contains(&tc.function.name.as_str())
                    && !matches!(
                        tc.function.name.as_str(),
                        "search_knowledge" | "knowledge_tree"
                    ))
            {
                messages.push(ChatMessage {
                    role: "tool".into(),
                    content: Some("Denied: subagent tools are read-only.".into()),
                    tool_calls: None,
                    tool_call_id: Some(tc.id),
                    image_paths: Vec::new(),
                });
                continue;
            }
            let parsed =
                serde_json::from_str::<Value>(&tc.function.arguments).unwrap_or_else(|_| json!({}));
            let mut dummy = AgentToolCallRecord {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                args_json: tc.function.arguments.clone(),
                status: "running".into(),
                output_preview: String::new(),
                duration_ms: 0,
                exit_code: None,
                task_id: None,
                file_path: None,
                previous_content: None,
                undo_expected_state: None,
                file_existed: false,
                diff_preview: None,
                added_lines: 0,
                removed_lines: 0,
                screenshot_path: None,
                cursor_x: None,
                cursor_y: None,
                undone: false,
            };
            let out = run_single_tool(
                workspace,
                &tc.function.name,
                &parsed,
                &mut dummy,
                rag_index,
                cancel,
            )
            .await;
            messages.push(ChatMessage {
                role: "tool".to_string(),
                content: Some(format!(
                    "[Tool status: {}]\n{}",
                    if dummy.status == "running" {
                        "success"
                    } else {
                        &dummy.status
                    },
                    tool_result_for_model(&out, 4500)
                )),
                tool_calls: None,
                tool_call_id: Some(tc.id),
                image_paths: Vec::new(),
            });
        }
    }

    if final_reply.trim().is_empty() {
        SubagentReport {
            completed: false,
            text: format!(
                "[Subagent: {role}] Finished {max_steps} steps without a final text summary."
            ),
        }
    } else {
        SubagentReport {
            completed: true,
            text: format!("[Subagent: {role}]\n{}", truncate_chars(&final_reply, 6000)),
        }
    }
}
