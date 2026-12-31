//! The `agent` node: a model that works with tools until it has an answer.

use crate::engine::executor::{graph_run::agent_gave_no_answer, run_state::AGENT_NO_ANSWER};
use crate::inference::context_window::chat_prompt_tokens;
use std::time::Duration;

use super::model::ConnectedModel;
use crate::engine::executor::isolated_policy::{
    isolated_agent_tool_allowed, isolated_workflow_workspace,
};
use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::run_state::{drain_live_instructions, reserve_llm_call, EventEmitter};
use crate::engine::executor::{NodeCall, NodeStepOutcome};
use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, LogStreamKind, NodeStatusKind, RunOutcomeKind,
    WorkflowGraph,
};
use crate::hardware::RuntimeBackendKind;
use crate::inference::context_window::{
    chat_tool_bytes, compact_agent_messages, compact_local_agent_messages, compaction_threshold,
    deduplicate_file_reads, local_compaction_threshold,
};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::llama_cpp::RuntimeLease;
use crate::inference::{
    parse_inline_tool_calls, resolve_image_path, ChatMessage, ChatRequest, ToolCall,
    ToolCallFunction,
};
use crate::inference::{ChatResponse, ModelError};
use crate::text::truncate;
use crate::tools::ToolResult;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

mod synthesis;
mod token_sink;
mod toolbox;

use self::synthesis::final_synthesis;
use self::token_sink::TokenSink;
use self::toolbox::{AgentToolbox, Wiring};

/// How many times one agent node hands a schema-breaking tool call back to the model before failing.
const MAX_INVALID_TOOL_ARGS_RETRIES: u32 = 3;
/// Steps of an agent whose node leaves the limit on automatic.
const AUTO_MAX_STEPS: usize = 10_000;
/// Identical steps in a row, or replies cut short, that make the engine step in.
const MAX_REPEATS: u32 = 3;

const RUN_STOPPED: &str = "Run stopped immediately by the user.";

/// Most characters of one tool result an agent reads: a whole `read_file` page (18 KB) fits.
const MAX_TOOL_RESULT_CHARS: usize = 20_000;

/// A tool result within the limit. A longer one keeps its start and its end: the end of a build
/// or test log is where the errors are.
fn tool_output_excerpt(text: &str) -> String {
    let length = text.chars().count();
    if length <= MAX_TOOL_RESULT_CHARS {
        return text.to_string();
    }
    let half = MAX_TOOL_RESULT_CHARS / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(length - half).collect();
    format!(
        "{start}\n[… {} characters left out …]\n{end}",
        length - 2 * half
    )
}

#[cfg(test)]
#[test]
fn a_long_tool_result_keeps_its_end() {
    let log = format!("start{}error: the last line", "x".repeat(50_000));
    let shown = tool_output_excerpt(&log);
    assert!(shown.starts_with("start") && shown.ends_with("error: the last line"));
    assert!(shown.chars().count() < MAX_TOOL_RESULT_CHARS + 100);
    assert_eq!(tool_output_excerpt("short"), "short");
}

/// Seconds to wait before each new attempt of an agent step whose model failed.
const RETRY_WAITS: [u64; 5] = [3, 20, 60, 180, 600];
/// A spent plan renews in hours, or in a week at most: look again every ten minutes until then.
const PLAN_LIMIT_WAIT: u64 = 600;
const PLAN_LIMIT_CHECKS: usize = 8 * 24 * 6;

/// Failures that another attempt cannot fix: the setup is wrong, not the moment.
fn worth_retrying(outcome: &RunOutcomeKind, message: &str) -> bool {
    match outcome {
        RunOutcomeKind::Exhausted => agent_gave_no_answer(message),
        RunOutcomeKind::Failed => {
            !message.starts_with("GGUF model not found")
                && ![
                    "error 400",
                    "error 401",
                    "error 402",
                    "error 403",
                    "error 404",
                ]
                .iter()
                .any(|code| message.contains(code))
        }
        _ => false,
    }
}

/// The plan of the user is spent. Only its own message counts, never a model that quotes it.
fn waits_for_the_plan(message: &str) -> bool {
    message.starts_with(crate::inference::cloud::PLAN_LIMIT_REACHED)
}

#[cfg(test)]
#[test]
fn only_a_spent_plan_makes_the_run_wait() {
    assert!(waits_for_the_plan(
        "The ChatGPT plan limit for Loors has been reached (the five-hour window). See x."
    ));
    assert!(!waits_for_the_plan("API error 429 Too Many Requests"));
    assert!(!waits_for_the_plan("API error 401 Unauthorized"));
}

#[cfg(test)]
#[test]
fn only_failures_of_the_moment_are_retried() {
    use crate::engine::executor::run_state::AGENT_SYNTHESIS_TRUNCATED;
    use RunOutcomeKind::{Cancelled, Exhausted, Failed};
    for (outcome, message) in [
        (Failed, "API error 503 Service Unavailable"),
        (Failed, "error sending request for url"),
        (Exhausted, AGENT_NO_ANSWER),
        (Exhausted, AGENT_SYNTHESIS_TRUNCATED),
    ] {
        assert!(worth_retrying(&outcome, message), "{message}");
    }
    for (outcome, message) in [
        (Failed, "API error 401 Unauthorized"),
        (Failed, "GGUF model not found at 'x'."),
        (Exhausted, "LLM call budget exhausted"),
        (Cancelled, "Run stopped by the user."),
    ] {
        assert!(!worth_retrying(&outcome, message), "{message}");
    }
}

/// Runs an agent node, starting it again with a clean conversation up to `retries` times when the
/// model server drops, is busy or answers nothing. Long runs depend on it: a workflow that has
/// worked for hours must not end over one lost connection.
#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_agent_node(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall { node, cancel, .. } = call;
    let retries = node.number("retries", 0).min(20) as usize;
    let mut attempt = 0;
    let mut limit_checks = 0;
    loop {
        let result = run_agent_attempt(call, ctx, log).await;
        let NodeStepOutcome::Finish(outcome, message) = &result else {
            return result;
        };
        // Not counted as a failed attempt: going on without a model would spoil the next steps.
        let wait = if retries > 0 && waits_for_the_plan(message) && limit_checks < PLAN_LIMIT_CHECKS
        {
            limit_checks += 1;
            if limit_checks == 1 {
                log(
                    ctx.iteration,
                    LogStreamKind::System,
                    format!("{message} The run waits here and goes on by itself when the plan renews. You can also stop it and run it again later."),
                );
            }
            PLAN_LIMIT_WAIT
        } else if attempt < retries && worth_retrying(outcome, message) {
            let wait = RETRY_WAITS[attempt.min(RETRY_WAITS.len() - 1)];
            attempt += 1;
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!(
                    "The step failed: {message} Trying again in {wait} s ({attempt}/{retries})."
                ),
            );
            wait
        } else {
            return result;
        };
        let until = tokio::time::Instant::now() + Duration::from_secs(wait);
        while tokio::time::Instant::now() < until {
            if cancel.load(Ordering::SeqCst) {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Run stopped by the user.".to_string(),
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_attempt(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall {
        run_id,
        node,
        graph,
        node_map,
        backend,
        llama,
        cancel,
        emit,
        ..
    } = call;
    let node_ws = effective_workspace(graph, node_map, node, ctx);
    let model = match ConnectedModel::find(node, graph, node_map, backend) {
        Ok(model) => model,
        // A made-up answer would pass for the agent's work in the next steps.
        Err(missing) => {
            log(ctx.iteration, LogStreamKind::Stderr, missing.explain());
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, missing.explain());
        }
    };
    let step = AgentStep {
        run_id,
        node,
        node_ws: &node_ws,
        backend,
        llama,
        cancel,
        emit,
        log,
        iter: ctx.iteration,
        model: &model,
        isolated: crate::tools::commands::isolated_tools_required(),
    };
    match step.run(graph, node_map, ctx).await {
        Ok(answer) => {
            ctx.last.agent_output = answer;
            NodeStepOutcome::Continue("exec".to_string())
        }
        Err(outcome) => outcome,
    }
}

/// One visit of the run to an agent node.
struct AgentStep<'a, L: Fn(u32, LogStreamKind, String)> {
    run_id: &'a str,
    node: &'a GraphNode,
    node_ws: &'a str,
    backend: &'a RuntimeBackendKind,
    llama: &'a LlamaCppManager,
    cancel: &'a Arc<AtomicBool>,
    emit: &'a EventEmitter,
    log: &'a L,
    iter: u32,
    model: &'a ConnectedModel<'a>,
    isolated: bool,
}

/// A model call that gave no answer.
enum AskFailure {
    /// The node ends here.
    Stop(NodeStepOutcome),
    Model(ModelError),
}

/// Shortens a conversation that does not fit in the budget; says whether it changed anything.
type Compact = fn(&mut [ChatMessage], usize, u32) -> bool;

/// What the agent has done several times in a row.
#[derive(Default)]
struct Repeats {
    last_calls: String,
    count: u32,
}

impl Repeats {
    /// Whether these calls have now been made `MAX_REPEATS` times in a row.
    fn is_stuck(&mut self, calls: String) -> bool {
        if calls == self.last_calls {
            self.count += 1;
        } else {
            self.last_calls = calls;
            self.count = 1;
        }
        let stuck = self.count >= MAX_REPEATS;
        if stuck {
            self.count = 0;
        }
        stuck
    }
}

impl<L: Fn(u32, LogStreamKind, String)> AgentStep<'_, L> {
    fn say(&self, stream: LogStreamKind, text: impl Into<String>) {
        (self.log)(self.iter, stream, text.into());
    }

    fn show_status(&self, message: String) {
        (self.emit)(EngineEvent::NodeStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node.id.clone(),
            status: NodeStatusKind::Running,
            iteration: self.iter,
            message: Some(message),
        });
    }

    fn stop_if_cancelled(&self) -> Result<(), NodeStepOutcome> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Cancelled during the Agent Node.".to_string(),
            ));
        }
        Ok(())
    }

    /// Works until the model gives its final answer, and returns it.
    async fn run(
        &self,
        graph: &WorkflowGraph,
        node_map: &HashMap<String, &GraphNode>,
        ctx: &mut ExecutionContext,
    ) -> Result<String, NodeStepOutcome> {
        let mut system_prompt = ctx.render_template(
            &self
                .node
                .text("systemPrompt", "You are an expert software engineer."),
        );
        let enabled_tools = self.enabled_tools()?;
        let mut toolbox = AgentToolbox::connect(
            Wiring {
                node: self.node,
                graph,
                node_map,
            },
            ctx,
            self.node_ws,
            &enabled_tools,
            self.isolated,
            &mut system_prompt,
            self.log,
        )
        .await;
        let lease = self.load_model().await?;
        let port = lease.as_ref().map(|lease| lease.port);
        let mut messages = vec![
            ChatMessage::text("system", system_prompt),
            ChatMessage {
                image_paths: self.input_images(ctx),
                ..ChatMessage::text(
                    "user",
                    match self.node.optional("promptTemplate") {
                        Some(template) => ctx.render_template(&template),
                        None => ctx.current_prompt.clone(),
                    },
                )
            },
        ];

        let step_limit = self.node.number("maxSteps", 0) as usize;
        let max_steps = if step_limit == 0 {
            AUTO_MAX_STEPS
        } else {
            step_limit
        };
        let mut repeats = Repeats::default();
        let mut invalid_args_retries: u32 = 0;
        // Text of an answer without tools (prose, a report) that hit the output limit.
        let mut answer_so_far = String::new();

        for step in 1..=max_steps {
            self.stop_if_cancelled()?;
            let step_tag = if step_limit == 0 {
                format!("step {step} (auto)")
            } else {
                format!("step {step}/{max_steps}")
            };
            self.take_live_instructions(ctx, &mut messages);
            self.say(LogStreamKind::System, format!("Agent {step_tag}..."));

            let asked = self
                .ask(port, &mut messages, &toolbox.tool_defs, &step_tag, ctx)
                .await;
            let answer = match asked {
                Ok(answer) => answer,
                Err(AskFailure::Stop(outcome)) => return Err(outcome),
                // A call that breaks its own schema is the model's to correct, like any failed
                // tool call; nothing from that response ran. Failing the whole run here would
                // throw away every step already spent.
                Err(AskFailure::Model(err @ ModelError::InvalidToolArguments(_)))
                    if step < max_steps && invalid_args_retries < MAX_INVALID_TOOL_ARGS_RETRIES =>
                {
                    invalid_args_retries += 1;
                    self.say(
                        LogStreamKind::System,
                        format!("{err}. Asking the model to resend the call ({invalid_args_retries}/{MAX_INVALID_TOOL_ARGS_RETRIES})."),
                    );
                    messages.push(ChatMessage::text(
                        "user",
                        format!("{err}. No tool from that response was executed. Send the call again with arguments that follow the tool's schema."),
                    ));
                    continue;
                }
                Err(AskFailure::Model(err)) => {
                    let err = err.to_string();
                    self.say(LogStreamKind::Stderr, err.clone());
                    return Err(NodeStepOutcome::Finish(RunOutcomeKind::Failed, err));
                }
            };

            let calls = self.tool_calls_in(&answer);
            if calls.is_empty() {
                if !was_cut_short(&answer) {
                    return Ok(answer_so_far + &answer.content);
                }
                if answer.finish_reason.as_deref() == Some("length")
                    && toolbox.tool_defs.is_empty()
                    && !answer.content.trim().is_empty()
                    && step < max_steps
                    && repeats.count < MAX_REPEATS
                {
                    repeats.count += 1;
                    answer_so_far.push_str(&answer.content);
                    self.ask_for_the_rest(answer.content, &mut messages);
                    continue;
                }
                if step == max_steps || repeats.count >= MAX_REPEATS {
                    return Err(NodeStepOutcome::Finish(
                        RunOutcomeKind::Exhausted,
                        AGENT_NO_ANSWER.into(),
                    ));
                }
                repeats.count += 1;
                self.ask_to_go_on(answer, &mut messages);
                continue;
            }

            messages.push(ChatMessage::answer(&answer, calls.clone()));
            let signature = calls
                .iter()
                .map(|call| format!("{}:{}", call.function.name, call.function.arguments))
                .collect::<Vec<_>>()
                .join("|");
            self.run_tools(calls, &mut toolbox, &mut messages).await;
            if repeats.is_stuck(signature) {
                self.say(
                    LogStreamKind::System,
                    "Stall detector: the same call 3 times in a row; telling the agent to change approach or conclude.",
                );
                messages.push(ChatMessage::text(
                    "user",
                    "Engine notice: you have repeated exactly the same tool call 3 times in a row with no new results. Change file/approach or conclude your final report now without calling more tools.",
                ));
            }
        }

        if self.cancel.load(Ordering::SeqCst) {
            return Ok(String::new());
        }
        // Every step went into tools: one last turn without them, so the next nodes (an LLM
        // Judge, for example) get a real summary.
        self.say(
            LogStreamKind::System,
            "Tool step limit reached — generating final synthesis...",
        );
        messages.push(ChatMessage::text(
            "user",
            "You have reached the tool-step limit. Do NOT emit <tool_call> tags or try to call functions; answer directly in clean Markdown summarising your concrete findings.",
        ));
        let fitted = self.fit_to_context(&mut messages, &[], port.is_some());
        let request = ChatRequest {
            max_tokens: self.model.max_tokens(),
            ..self.model.request(self.node, fitted)
        };
        final_synthesis(
            request,
            port,
            self.model,
            self.llama,
            self.cancel,
            ctx,
            self.log,
        )
        .await
    }

    /// The tools the node turns on; in isolated mode, only the ones allowed there, and only when
    /// the node works in the isolated workspace.
    fn enabled_tools(&self) -> Result<Vec<String>, NodeStepOutcome> {
        let mut tools = self.node.texts("tools");
        if self.isolated {
            self.check_isolated_workspace()
                .map_err(|err| NodeStepOutcome::Finish(RunOutcomeKind::Failed, err))?;
            tools.retain(|tool| isolated_agent_tool_allowed(tool));
        }
        Ok(tools)
    }

    fn check_isolated_workspace(&self) -> Result<(), String> {
        let allowed = std::env::var_os("LOORS_ISOLATED_WORKSPACE")
            .filter(|value| !value.is_empty())
            .ok_or("LOORS_ISOLATED_WORKSPACE is required in isolated workflow mode")?;
        let workspace = std::fs::canonicalize(self.node_ws)
            .map_err(|_| "Agent workspace directory is unavailable")?;
        let allowed = std::fs::canonicalize(allowed)
            .map_err(|_| "LOORS_ISOLATED_WORKSPACE is unavailable")?;
        isolated_workflow_workspace(&workspace, &allowed).map(|_| ())
    }

    async fn load_model(&self) -> Result<Option<RuntimeLease<'_>>, NodeStepOutcome> {
        let name = self.model.short_name();
        if self.model.is_cloud() {
            self.show_model_ready(&name);
            self.say(
                LogStreamKind::System,
                format!("Using cloud/API provider '{name}'..."),
            );
            return Ok(None);
        }
        self.show_status(format!("Loading {name}..."));
        self.say(
            LogStreamKind::System,
            format!(
                "Loading GGUF model '{name}' in llama.cpp ({})...",
                self.model.runtime_version
            ),
        );
        match self.model.lease(self.llama, self.cancel).await {
            Ok(lease) => {
                self.show_model_ready(&name);
                Ok(lease)
            }
            Err(ModelError::Cancelled) => Err(NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                RUN_STOPPED.to_string(),
            )),
            Err(err) => {
                let err = err.to_string();
                self.say(LogStreamKind::Stderr, err.clone());
                Err(NodeStepOutcome::Finish(RunOutcomeKind::Failed, err))
            }
        }
    }

    fn show_model_ready(&self, name: &str) {
        (self.emit)(EngineEvent::ModelState {
            loaded: true,
            model_name: Some(name.to_string()),
            context_size: Some(self.model.context_size),
            cloud: self.model.is_cloud(),
        });
    }

    fn input_images(&self, ctx: &ExecutionContext) -> Vec<String> {
        let image = self
            .node
            .optional("imagePath")
            .map(|raw| ctx.render_template(&raw))
            .and_then(|path| {
                if self.isolated {
                    crate::tools::resolve_safe_path(self.node_ws, &path)
                        .ok()
                        .filter(|path| path.is_file())
                        .map(|path| path.to_string_lossy().into_owned())
                } else {
                    resolve_image_path(self.node_ws, &path)
                }
            });
        if let Some(path) = &image {
            self.say(LogStreamKind::System, format!("Attaching image: {path}"));
        }
        image.into_iter().collect()
    }

    /// Adds what the user has written in the chat drawer since the last step.
    fn take_live_instructions(&self, ctx: &mut ExecutionContext, messages: &mut Vec<ChatMessage>) {
        for instruction in drain_live_instructions(self.run_id) {
            self.say(
                LogStreamKind::System,
                format!("💬 Live instruction from the user: {instruction}"),
            );
            ctx.current_prompt = format!(
                "{}\n\n[User instruction]: {instruction}",
                ctx.current_prompt
            );
            messages.push(ChatMessage::text(
                "user",
                format!("[LIVE USER INSTRUCTION — HIGH PRIORITY]: {instruction}"),
            ));
        }
    }

    /// The conversation as it is sent: repeated file reads once, and old tool output shortened
    /// (in `messages` too) when it no longer fits.
    fn fit_to_context(
        &self,
        messages: &mut [ChatMessage],
        tools: &[Value],
        local: bool,
    ) -> Vec<ChatMessage> {
        let compact_at = self.model.profile.compact_at_tokens;
        let (compact, budget): (Compact, u32) = if local {
            (
                compact_local_agent_messages,
                local_compaction_threshold(
                    self.model.context_size,
                    compact_at,
                    self.model.max_tokens(),
                ),
            )
        } else {
            (
                compact_agent_messages,
                compaction_threshold(self.model.context_size, compact_at),
            )
        };
        let tool_bytes = chat_tool_bytes(tools);
        let mut fitted = messages.to_vec();
        if budget == 0 || chat_prompt_tokens(&fitted, tool_bytes) <= budget as usize {
            return fitted;
        }
        crate::agent_chat::context::drop_reasoning(messages);
        crate::agent_chat::context::drop_reasoning(&mut fitted);
        deduplicate_file_reads(&mut fitted);
        if compact(&mut fitted, tool_bytes, budget) {
            compact(messages, tool_bytes, budget);
            self.say(
                LogStreamKind::System,
                "Automatic context compaction applied to avoid exceeding ctx_size.",
            );
        }
        fitted
    }

    async fn ask(
        &self,
        port: Option<u16>,
        messages: &mut [ChatMessage],
        tools: &[Value],
        step_tag: &str,
        ctx: &mut ExecutionContext,
    ) -> Result<ChatResponse, AskFailure> {
        let request = ChatRequest {
            tools: tools.to_vec(),
            max_tokens: self.model.max_tokens(),
            ..self.model.request(
                self.node,
                self.fit_to_context(messages, tools, port.is_some()),
            )
        };
        let mut sink = TokenSink::new(
            self.run_id,
            &self.node.id,
            self.iter,
            step_tag,
            self.emit,
            self.log,
        );
        self.show_status(format!("{step_tag}: thinking..."));

        reserve_llm_call(ctx).map_err(AskFailure::Stop)?;
        let mut answer = self
            .model
            .ask(
                self.llama,
                port,
                request.clone(),
                self.cancel,
                |thinking, token| sink.push(thinking, token),
            )
            .await;
        if matches!(answer, Err(ModelError::UnreadableToolCall(_))) {
            let repeat_penalty = (request.repeat_penalty.unwrap_or(1.0) + 0.10).clamp(1.08, 1.18);
            let temperature = request.temperature.max(0.55);
            self.say(
                LogStreamKind::System,
                format!("Tool call JSON truncated by a repetition loop; retrying automatically with repeat_penalty={repeat_penalty:.2}, temperature={temperature:.2}..."),
            );
            reserve_llm_call(ctx).map_err(AskFailure::Stop)?;
            let calmer = ChatRequest {
                repeat_penalty: Some(repeat_penalty),
                temperature,
                ..request
            };
            answer = self
                .model
                .ask(self.llama, port, calmer, self.cancel, |thinking, token| {
                    sink.push(thinking, token)
                })
                .await;
        }
        match answer {
            Err(ModelError::Cancelled) => Err(AskFailure::Stop(NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                RUN_STOPPED.to_string(),
            ))),
            answer => {
                sink.finish();
                answer.map_err(AskFailure::Model)
            }
        }
    }

    /// The calls of a complete answer, also when the model wrote them as text.
    fn tool_calls_in(&self, answer: &ChatResponse) -> Vec<ToolCall> {
        if answer.finish_reason.as_deref() == Some("length") {
            return Vec::new();
        }
        if !answer.tool_calls.is_empty() || !answer.content.contains("<tool_call>") {
            return answer.tool_calls.clone();
        }
        let rescued = parse_inline_tool_calls(&answer.content);
        if !rescued.is_empty() {
            self.say(
                LogStreamKind::System,
                format!(
                    "Auto-repair: recovered {} <tool_call> calls from text.",
                    rescued.len()
                ),
            );
        }
        rescued
    }

    fn ask_to_go_on(&self, answer: ChatResponse, messages: &mut Vec<ChatMessage>) {
        self.say(
            LogStreamKind::System,
            "The turn ended during the reasoning block (or at the output token limit); auto-continuing to complete the action or report...",
        );
        if !answer.content.trim().is_empty() {
            messages.push(ChatMessage::text("assistant", answer.content));
        }
        messages.push(ChatMessage::text(
            "user",
            "Your previous reply was cut off before emitting the tool call or the final report. Run the necessary tool now (e.g. read_file / write_file) or write the conclusion directly.",
        ));
    }

    /// Both parts are joined afterwards.
    fn ask_for_the_rest(&self, part: String, messages: &mut Vec<ChatMessage>) {
        self.say(
            LogStreamKind::System,
            "The answer reached the output limit; asking for the rest of it.",
        );
        messages.push(ChatMessage::text("assistant", part));
        messages.push(ChatMessage::text("user", "Your answer was cut off at the output limit. Continue from the exact character where it stopped, without repeating or commenting anything; both parts will be joined as they are."));
    }

    /// Runs the calls of one answer and adds their results to the conversation.
    async fn run_tools(
        &self,
        calls: Vec<ToolCall>,
        toolbox: &mut AgentToolbox,
        messages: &mut Vec<ChatMessage>,
    ) {
        let mut screenshots: Vec<String> = Vec::new();
        for call in calls {
            let name = call.function.name.as_str();
            let enabled = toolbox
                .tool_defs
                .iter()
                .any(|tool| tool["function"]["name"].as_str() == Some(name));
            let content = if enabled {
                self.show_status(format!("Tool: {name}"));
                self.say(LogStreamKind::System, format!("Tool call -> {name}"));
                if self.cancel.load(Ordering::SeqCst) {
                    break;
                }
                self.run_tool(&call, toolbox, &mut screenshots).await
            } else {
                self.say(LogStreamKind::Stderr, format!("Tool disabled: {name}"));
                format!("The tool '{name}' is not enabled for this node.")
            };
            messages.push(ChatMessage {
                tool_call_id: Some(call.id),
                ..ChatMessage::text("tool", content)
            });
        }
        if !screenshots.is_empty() {
            messages.push(ChatMessage {
                image_paths: screenshots,
                ..ChatMessage::text(
                    "user",
                    "[Screenshots of the browser actions above, in order. Judge what they show]",
                )
            });
        }
    }

    async fn run_tool(
        &self,
        call: &ToolCall,
        toolbox: &mut AgentToolbox,
        screenshots: &mut Vec<String>,
    ) -> String {
        let ToolCallFunction { name, arguments } = &call.function;
        let args = if arguments.trim().is_empty() {
            Ok(serde_json::json!({}))
        } else {
            serde_json::from_str::<Value>(arguments)
        };
        let result = match args {
            Err(err) => ToolResult::failed(format!(
                "JSON syntax error in arguments for '{name}': {err}. Received: {}. Fix the JSON and retry.",
                truncate(arguments, 240)
            )),
            Ok(args) if !args.is_object() => {
                ToolResult::failed("Tool arguments must be a JSON object")
            }
            Ok(args) => {
                toolbox
                    .call(
                        name,
                        args,
                        self.node_ws,
                        self.backend,
                        self.cancel,
                        self.model.sees_images.then_some(screenshots),
                    )
                    .await
            }
        };
        self.say(
            LogStreamKind::Stdout,
            format!(
                "Tool {name}: {} ({} bytes)",
                result.status.record_status(),
                result.output.len()
            ),
        );
        tool_output_excerpt(&result.into_model_message())
    }
}

/// Whether an answer without tool calls stopped before saying anything final.
fn was_cut_short(answer: &ChatResponse) -> bool {
    answer.content.trim().is_empty()
        || matches!(
            answer.finish_reason.as_deref(),
            Some("length" | "tool_calls" | "function_call")
        )
}
