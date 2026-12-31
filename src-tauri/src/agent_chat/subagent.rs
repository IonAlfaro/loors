//! Runs research subagents and handles their context limits.

use super::*;

pub(super) struct SubagentReport {
    pub(super) completed: bool,
    pub(super) text: String,
}

/// What a subagent is asked for.
pub(super) struct SubagentTask {
    pub(super) role: String,
    pub(super) task: String,
    /// What the agent of the project that was named says of itself.
    pub(super) instructions: String,
    /// The model that agent asks for.
    pub(super) model: Option<String>,
    pub(super) max_steps: usize,
}

impl SubagentTask {
    pub(super) fn read(workspace: &str, args: &Value) -> Result<Self, String> {
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let task = text("task").ok_or("A subagent requires a non-empty 'task'; none started.")?;
        let agent = text("agent")
            .map(|name| custom::find_agent(workspace, name))
            .transpose()?;
        let named = agent.as_ref().map(|agent| agent.name.clone());
        let role = text("role").map(str::to_owned).or(named);
        let (instructions, model) = agent
            .map(|agent| (agent.instructions, agent.model))
            .unwrap_or_default();
        Ok(Self {
            role: role.unwrap_or_else(|| "Research Subagent".into()),
            task: task.to_owned(),
            instructions,
            model,
            max_steps: args["max_steps"].as_u64().unwrap_or(15).clamp(2, 30) as usize,
        })
    }

    /// The first message of the subagent.
    pub(super) fn request(&self) -> String {
        let instructions = match self.instructions.as_str() {
            "" => String::new(),
            text => format!("Your instructions:\n{text}\n\n"),
        };
        let Self { role, task, .. } = self;
        format!("Your role: {role}\n\n{instructions}Task:\n{task}")
    }
}

/// A report for a subagent that stopped before it had an answer.
fn stopped(role: &str, why: impl std::fmt::Display) -> SubagentReport {
    SubagentReport {
        completed: false,
        text: format!("[Subagent: {role}] {why}"),
    }
}

/// The read-only tools a subagent may use; the verifier gets a narrower set so it cannot
/// look things up outside the workspace.
fn subagent_tools(role: &str, has_rag: bool, strict_isolation: bool) -> Vec<Value> {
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
    if has_rag {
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
    sub_tools
}

fn plain_message(role: &str, content: String) -> ChatMessage {
    ChatMessage {
        role: role.to_string(),
        content: Some(content),
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
        reasoning: None,
    }
}

/// One subagent's setup: what it may use and how much room it has.
struct Subagent<'a> {
    workspace: &'a str,
    model: &'a HelperModel<'a>,
    role: &'a str,
    rag_index: &'a Option<KnowledgeIndex>,
    cancel: &'a Arc<AtomicBool>,
    state: &'a AgentTurnState,
    strict_isolation: bool,
    tools: Vec<Value>,
    tool_bytes: usize,
    capacity: u32,
    output_limit: u32,
    reasoning: Option<String>,
}

impl Subagent<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// The request for the next step: the history trimmed to fit, and how many tokens the
    /// answer may take. `Err` is the report to give when nothing more fits.
    async fn next_request(
        &self,
        messages: &mut Vec<ChatMessage>,
        output_limit: u32,
    ) -> Result<ChatRequest, SubagentReport> {
        let capacity = self.capacity;
        let mut max_tokens = output_limit;
        if capacity > 0 {
            let target = capacity.saturating_sub(output_limit);
            // Until then it only grows, so that caches and reasoning stay valid.
            if chat_prompt_tokens(messages, self.tool_bytes) > target as usize {
                context::deduplicate_file_reads(messages);
                context::drop_reasoning(messages);
                let fixed = chat_prompt_tokens(&messages[..2], self.tool_bytes);
                context::trim_exchanges(
                    messages,
                    (target as usize * 65 / 100).saturating_sub(fixed),
                );
                compact_local_agent_messages(messages, self.tool_bytes, target);
            }
            let reasoning = self.reasoning.as_deref();
            let counted = self
                .model
                .count(messages, &self.tools, reasoning, self.cancel)
                .await;
            let used = counted.unwrap_or_else(|| chat_prompt_tokens(messages, self.tool_bytes));
            if used >= capacity as usize {
                return Err(stopped(self.role, "Context exhausted."));
            }
            max_tokens = max_tokens.min(capacity - used as u32);
        }
        Ok(ChatRequest {
            messages: messages.clone(),
            tools: self.tools.clone(),
            temperature: 0.2,
            top_p: Some(0.95),
            max_tokens: Some(max_tokens),
            min_p: None,
            repeat_penalty: None,
            seed: None,
            reasoning_effort: self.reasoning.clone(),
        })
    }

    /// Runs one tool call and returns the message that carries its result. Anything that could
    /// change the workspace is refused.
    async fn run_tool(&self, tc: crate::inference::ToolCall) -> ChatMessage {
        let name = tc.function.name.as_str();
        let allowed =
            READONLY_TOOLS.contains(&name) || matches!(name, "search_knowledge" | "knowledge_tree");
        let parsed =
            serde_json::from_str::<Value>(&tc.function.arguments).unwrap_or_else(|_| json!({}));
        let closed_site = (name == "fetch_url")
            .then(|| fetch_host(&parsed))
            .flatten()
            .filter(|host| {
                !self
                    .state
                    .sites
                    .lock()
                    .is_ok_and(|sites| sites.permits(host))
            });
        let mut message = if (self.strict_isolation && !isolated_subagent_tool_allowed(name))
            || !allowed
        {
            plain_message("tool", "Denied: subagent tools are read-only.".into())
        } else if let Some(host) = closed_site {
            plain_message(
                    "tool",
                    format!("Denied: {host} has not been allowed in this conversation. Say in your report that it needs to be opened; the main agent can ask the user."),
                )
        } else {
            let mut record = super::tool_round::new_call_record(&tc);
            let out = run_single_tool(
                self.workspace,
                &tc.function.name,
                &parsed,
                &mut record,
                self.rag_index,
                self.cancel,
            )
            .await;
            plain_message(
                "tool",
                format!(
                    "[Tool status: {}]\n{}",
                    if record.status == "running" {
                        "success"
                    } else {
                        &record.status
                    },
                    tool_result_for_model(&out, 4500)
                ),
            )
        };
        message.tool_call_id = Some(tc.id);
        message
    }
}

pub(super) async fn run_subagent_loop(
    workspace: &str,
    model: &HelperModel<'_>,
    asked: &SubagentTask,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
    state: &AgentTurnState,
) -> SubagentReport {
    let (role, max_steps) = (asked.role.as_str(), asked.max_steps);
    let strict_isolation = crate::tools::commands::isolated_tools_required();
    if strict_isolation && !cfg!(target_os = "linux") {
        return stopped(
            role,
            "Independent workspace verification unavailable under strict isolation on this platform.",
        );
    }
    let tools = subagent_tools(role, rag_index.is_some(), strict_isolation);
    let capacity = model.capacity;
    let reasoning = match state
        .reasoning_effort
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("off" | "none") => Some("off".to_string()),
        _ if model.is_local() => Some("low".to_string()),
        _ => None,
    };
    let agent = Subagent {
        workspace,
        model,
        role,
        rag_index,
        cancel,
        state,
        strict_isolation,
        tool_bytes: chat_tool_bytes(&tools),
        tools,
        capacity,
        output_limit: if capacity == 0 {
            2048
        } else {
            (capacity / 4).clamp(1, 2048)
        },
        reasoning,
    };

    // The system prompt is the same for every subagent of the workspace and the role goes
    // with the task, so siblings share one prompt prefix a local server evaluates once and
    // reuses from its cache.
    let mut messages = vec![
        plain_message(
            "system",
            format!(
                "You are an isolated read-only subagent working in workspace '{workspace}'. \
                 Use your tools to investigate thoroughly and return a concise, factual report with exact file paths and line numbers."
            ),
        ),
        plain_message("user", asked.request()),
    ];

    let mut final_reply = String::new();
    let mut problem = String::new();
    for _step in 0..max_steps {
        if agent.cancelled() {
            return stopped(role, "Cancelled.");
        }
        if !agent.state.reserve_inference() {
            return stopped(role, "Global inference budget exhausted.");
        }
        let req = match agent.next_request(&mut messages, agent.output_limit).await {
            Ok(req) => req,
            Err(report) => return report,
        };
        let res = agent.model.ask(req, cancel).await;

        if agent.cancelled() {
            return stopped(role, "Cancelled.");
        }
        let resp = match res {
            Ok(r) => r,
            Err(e) => return stopped(role, format!("Error: {e}")),
        };

        // A reply cut off by the length limit loses its tool calls; what was inspected so far
        // still makes a report, asked for below.
        if resp.finish_reason.as_deref() == Some("length") {
            break;
        }
        let mut tcs = resp.tool_calls.clone();
        if tcs.is_empty() && resp.content.contains("<tool_call>") {
            tcs = parse_inline_tool_calls(&resp.content);
        }
        if tcs.is_empty() {
            final_reply = resp.content;
            break;
        }

        messages.push(ChatMessage::answer(&resp, tcs.clone()));

        // Every tool a subagent has only reads, so the calls of one reply run together.
        let results =
            futures_util::future::join_all(tcs.into_iter().map(|tc| agent.run_tool(tc))).await;
        if agent.cancelled() {
            return stopped(role, "Cancelled.");
        }
        messages.extend(results);
    }

    // Out of steps, or cut off, while still calling tools: a report from the evidence gathered so far
    // beats discarding all of it, so ask once more, without tools, for the final answer.
    if final_reply.trim().is_empty()
        && !messages.is_empty()
        && !agent.cancelled()
        && agent.state.reserve_inference()
    {
        messages.push(plain_message(
            "user",
            "Stop here and do not call any more tools. Reply now with your final report based only on what you already inspected; if the evidence is not enough to be sure, say exactly what is missing."
                .to_string(),
        ));
        // Only the report is wanted now, so no room goes to reasoning, and a report cut at the
        // end is still worth more than none.
        let limit = agent.output_limit.saturating_mul(2);
        match agent.next_request(&mut messages, limit).await {
            Ok(mut req) => {
                req.tools = Vec::new();
                req.reasoning_effort = Some("off".into());
                match agent.model.ask(req, cancel).await {
                    Ok(resp) if resp.tool_calls.is_empty() => final_reply = resp.content,
                    Ok(_) => problem = "it kept calling tools".into(),
                    Err(error) => problem = error,
                }
            }
            Err(report) => problem = report.text,
        }
    }
    if let Some(call) = final_reply.find("<tool_call>") {
        final_reply.truncate(call);
    }

    if final_reply.trim().is_empty() {
        let inspected = inspected_paths(&messages);
        let mut text = format!("Used its {max_steps} steps without writing a report");
        if !problem.is_empty() {
            text.push_str(&format!(" ({})", truncate_chars(&problem, 300)));
        }
        text.push('.');
        if !inspected.is_empty() {
            text.push_str(&format!(" It read: {}.", inspected.join(", ")));
        }
        text.push_str(" Do this part yourself or give it a narrower task.");
        stopped(role, text)
    } else {
        SubagentReport {
            completed: true,
            text: format!("[Subagent: {role}]\n{}", truncate_chars(&final_reply, 6000)),
        }
    }
}

/// Files a subagent opened, for whoever has to go on without its report.
fn inspected_paths(messages: &[ChatMessage]) -> Vec<String> {
    let mut paths = Vec::new();
    for call in messages
        .iter()
        .filter_map(|m| m.tool_calls.as_ref())
        .flatten()
    {
        let path = serde_json::from_str::<Value>(&call.function.arguments)
            .ok()
            .filter(|_| call.function.name == "read_file")
            .and_then(|args| args.get("path")?.as_str().map(str::to_owned));
        if let Some(path) = path.filter(|path| !paths.contains(path)) {
            paths.push(path);
        }
    }
    paths.truncate(20);
    paths
}

#[cfg(test)]
mod parallelism_tests {
    use super::super::subagent_parallelism;
    use crate::inference::llama_cpp::LlamaCppManager;

    #[tokio::test]
    async fn a_fixed_slot_count_wins_and_automatic_follows_the_runtime() {
        let llama = LlamaCppManager::new();
        assert_eq!(subagent_parallelism(2, false, Some(8080), &llama).await, 2);
        assert_eq!(subagent_parallelism(9, true, None, &llama).await, 4);
        // A hosted model runs a few at once; a runtime that is not loaded, one.
        assert_eq!(subagent_parallelism(0, true, None, &llama).await, 3);
        assert_eq!(subagent_parallelism(0, false, Some(8080), &llama).await, 1);
        assert_eq!(subagent_parallelism(0, false, None, &llama).await, 1);
    }
}
