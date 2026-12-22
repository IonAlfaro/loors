//! One turn of one swarm agent: inference, tool execution against the shared board, and the
//! wrap-up that keeps the board from staying silent.

use super::{
    compact_tool_history, default_worker_tools, extract_mentions, parse_inline_tool_calls,
    reserve_run_llm_call, sanitize_worker_spec, swarm_tool_definitions, unfit_claimed_files,
    validate_file_format, EventEmitter, FileFormat, SwarmBoard, SwarmBoardEntry,
    SwarmModelDefaults, SwarmWorkerSpec,
};
use crate::engine::types::{EngineEvent, LogStreamKind};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{
    resolve_load_config_with_profile, ChatMessage, ChatRequest, ChatResponse, ModelLoadConfig,
    ToolCall,
};
use crate::runtime::find_installed_binary;
use crate::tools;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Output limit of one team turn when the model sets none: room for a whole file in a
/// write_file call and its thinking, not for an answer that never ends.
const TURN_MAX_TOKENS: u32 = 32_768;
/// Output limit of the forced report after an agent spent all its steps.
const WRAP_UP_MAX_TOKENS: u32 = 8_192;
const CANCELLED: &str = "__CANCELLED__";
const DEFAULT_SPAWN_PROMPT: &str =
    "Execute your assigned task accurately and report back to @coordinator.";

fn text_message(role: &str, content: String, tool_call_id: Option<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content),
        tool_calls: None,
        tool_call_id,
        image_paths: Vec::new(),
    }
}

fn str_arg<'v>(args: &'v Value, key: &str) -> Option<&'v str> {
    args.get(key).and_then(|v| v.as_str())
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(|v| v.as_array()).map(|arr| {
        arr.iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect()
    })
}

/// Worker spec described by the arguments of `swarm_spawn_worker` / one `swarm_spawn_batch` item.
/// Returns it with the task text (kept apart for the status summary).
fn worker_spec_from_args(
    args: &Value,
    default_role: &str,
    idx: usize,
) -> (SwarmWorkerSpec, String) {
    let raw_id = str_arg(args, "id").unwrap_or("").to_string();
    let raw_role = str_arg(args, "role").unwrap_or(default_role).to_string();
    let raw_prompt = str_arg(args, "system_prompt").unwrap_or("").to_string();
    let raw_task = str_arg(args, "task").unwrap_or("").to_string();
    let raw_tools = string_list(args.get("tools")).unwrap_or_else(default_worker_tools);
    let raw_steps = args.get("max_steps").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
    let spec = sanitize_worker_spec(
        SwarmWorkerSpec {
            id: raw_id,
            name: raw_role.clone(),
            role: raw_role,
            system_prompt: if raw_prompt.trim().is_empty() {
                DEFAULT_SPAWN_PROMPT.into()
            } else {
                raw_prompt
            },
            task: raw_task.clone(),
            model_path: String::new(),
            tools: raw_tools,
            max_steps: raw_steps,
            use_worktree: None,
            objective: String::new(),
            required_files: Vec::new(),
            required_file_format: None,
        },
        idx,
    );
    (spec, raw_task)
}

/// Insert (or replace by id) a spawned worker; the pool is capped at 200.
fn register_worker(roster: &mut Vec<SwarmWorkerSpec>, spec: &SwarmWorkerSpec) {
    if let Some(existing) = roster.iter_mut().find(|w| w.id == spec.id) {
        *existing = spec.clone();
    } else if roster.len() < 200 {
        roster.push(spec.clone());
    }
}

struct AgentTurn<'a> {
    run_id: &'a str,
    node_id: &'a str,
    node_title: &'a str,
    iteration: u32,
    agent_id: &'a str,
    agent_name: &'a str,
    agent_role: &'a str,
    is_coordinator: bool,
    allow_spawn: bool,
    can_finish: bool,
    workspace: &'a str,
    model_path: &'a str,
    defaults: &'a SwarmModelDefaults,
    enabled_tools: &'a [String],
    max_steps: usize,
    required_files: &'a [String],
    file_format: Option<&'a FileFormat>,
    limit_mentions: bool,
    roster: &'a Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    board: &'a Arc<SwarmBoard>,
    llama: &'a LlamaCppManager,
    gpu_semaphore: &'a Arc<Semaphore>,
    cancel: &'a Arc<AtomicBool>,
    emit: &'a EventEmitter,
    is_cloud: bool,
    local_config: Option<ModelLoadConfig>,
    messages: Vec<ChatMessage>,
    final_text: String,
    mentioned_targets: Vec<String>,
    posted_this_turn: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_single_swarm_agent_turn(
    run_id: &str,
    node_id: &str,
    node_title: &str,
    iteration: u32,
    agent_id: &str,
    agent_name: &str,
    agent_role: &str,
    is_coordinator: bool,
    allow_spawn: bool,
    can_finish: bool,
    system_prompt: &str,
    turn_prompt: &str,
    workspace: &str,
    model_path: &str,
    defaults: &SwarmModelDefaults,
    enabled_tools: &[String],
    max_steps: usize,
    required_files: &[String],
    file_format: Option<&FileFormat>,
    limit_mentions: bool,
    roster: &Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    board: &Arc<SwarmBoard>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gpu_semaphore: &Arc<Semaphore>,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
) -> Result<(String, Vec<String>), String> {
    let mut turn = AgentTurn {
        run_id,
        node_id,
        node_title,
        iteration,
        agent_id,
        agent_name,
        agent_role,
        is_coordinator,
        allow_spawn,
        can_finish,
        workspace,
        model_path,
        defaults,
        enabled_tools,
        max_steps,
        required_files,
        file_format,
        limit_mentions,
        roster,
        board,
        llama,
        gpu_semaphore,
        cancel,
        emit,
        is_cloud: crate::inference::cloud::is_cloud_model(model_path),
        local_config: None,
        messages: vec![
            text_message("system", system_prompt.to_string(), None),
            text_message("user", turn_prompt.to_string(), None),
        ],
        final_text: String::new(),
        mentioned_targets: Vec::new(),
        posted_this_turn: false,
    };
    turn.run(backend).await?;
    Ok((turn.final_text, turn.mentioned_targets))
}

impl AgentTurn<'_> {
    async fn run(&mut self, backend: &RuntimeBackendKind) -> Result<(), String> {
        self.emit_status("working", "Pensando y ejecutando turno...");
        self.resolve_local_config(backend)?;

        let mut all_tool_defs = tools::tool_definitions(self.enabled_tools);
        all_tool_defs.extend(swarm_tool_definitions(
            self.is_coordinator,
            self.allow_spawn,
        ));

        for step in 1..=self.max_steps.max(1) {
            if self.cancelled() {
                self.emit_status("waiting", "Detenido");
                return Err(CANCELLED.into());
            }
            if !self.run_step(step, &all_tool_defs).await? {
                break;
            }
        }

        if self.needs_wrap_up() {
            self.wrap_up().await?;
        }
        self.mirror_final_text();

        if self.board.finished_summary().is_none() {
            self.emit_status(
                "waiting",
                if self.is_coordinator {
                    "Waiting for deliveries from the workers"
                } else {
                    "Turn completed"
                },
            );
        }
        Ok(())
    }

    fn emit_status(&self, status: &str, summary: &str) {
        (self.emit)(EngineEvent::SwarmAgentStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            agent_id: self.agent_id.to_string(),
            agent_name: self.agent_name.to_string(),
            role: self.agent_role.to_string(),
            status: status.to_string(),
            summary: summary.to_string(),
        });
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn coordinator_finished(&self) -> bool {
        self.is_coordinator && self.board.finished_summary().is_some()
    }

    fn current_worker_ids(&self) -> Vec<String> {
        self.roster
            .lock()
            .map(|g| g.iter().map(|w| w.id.clone()).collect())
            .unwrap_or_default()
    }

    fn note_mentions(&mut self, mentions: &[String]) {
        for m in mentions {
            if !self.mentioned_targets.contains(m) {
                self.mentioned_targets.push(m.clone());
            }
        }
    }

    /// Local models need an installed runtime and a GGUF file; cloud models need nothing.
    fn resolve_local_config(&mut self, backend: &RuntimeBackendKind) -> Result<(), String> {
        if self.is_cloud {
            return Ok(());
        }
        let Some(rt) = find_installed_binary(backend.clone()) else {
            self.emit_status("error", "Runtime llama.cpp no instalado");
            return Err("No llama.cpp runtime is installed to run the local model.".into());
        };
        if !Path::new(self.model_path).exists() {
            self.emit_status("error", "GGUF model not found");
            return Err(format!("GGUF model not found: {}", self.model_path));
        }
        let (cfg, _prof) = resolve_load_config_with_profile(
            rt.binary_path,
            self.model_path,
            self.defaults.context_size,
            self.defaults.mmproj_path.clone(),
        );
        self.local_config = Some(cfg);
        Ok(())
    }

    fn build_request(&self, tools: Vec<Value>) -> ChatRequest {
        ChatRequest {
            messages: self.messages.clone(),
            tools,
            temperature: self.defaults.temperature,
            top_p: self.defaults.top_p,
            // A local model without its own limit still gets one: an answer that loops would
            // otherwise run until the context is full and hold the whole team for an hour. Cloud
            // providers stop on their own, and some refuse a limit above theirs.
            max_tokens: match self.defaults.max_tokens {
                Some(limit) => Some(limit),
                None if !self.is_cloud => Some(TURN_MAX_TOKENS),
                None => None,
            },
            min_p: Some(0.05),
            repeat_penalty: self.defaults.repeat_penalty,
            seed: None,
            reasoning_effort: self.defaults.reasoning_effort.clone(),
        }
    }

    /// Sends one request. The outer error is a setup failure (budget, cancel, lease); the inner
    /// one is what the model call itself returned.
    async fn infer(&self, req: ChatRequest) -> Result<Result<ChatResponse, String>, String> {
        if self.is_cloud {
            reserve_run_llm_call()?;
            return Ok(crate::inference::cloud::chat_stream_cloud(
                self.model_path,
                req,
                Some(self.cancel),
                |_, _| {},
            )
            .await);
        }
        let _permit = tokio::select! {
            permit = self.gpu_semaphore.acquire() => permit.map_err(|_| "Semaphore closed".to_string())?,
            _ = async {
                while !self.cancelled() {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            } => return Err(CANCELLED.into()),
        };
        let cfg = self
            .local_config
            .as_ref()
            .ok_or("Missing local model configuration")?;
        let lease = self
            .llama
            .lease_for_request(cfg.clone(), Some(self.cancel))
            .await?;
        reserve_run_llm_call()?;
        Ok(self
            .llama
            .chat_stream(lease.port, req, Some(self.cancel), |_, _| {})
            .await)
    }

    /// One inference round plus the tool calls it asks for. `false` ends the turn.
    async fn run_step(&mut self, step: usize, tool_defs: &[Value]) -> Result<bool, String> {
        // Local models have a fixed window: shrink old tool output before it overflows.
        if !self.is_cloud {
            compact_tool_history(
                &mut self.messages,
                self.defaults.context_size.unwrap_or(8192) as usize * 2,
            );
        }
        let req = self.build_request(tool_defs.to_vec());
        let resp = match self.infer(req).await? {
            Ok(r) => r,
            Err(e) if e == CANCELLED => {
                self.emit_status("waiting", "Detenido");
                return Err(CANCELLED.into());
            }
            Err(e) => {
                self.emit_status("error", &e);
                return Err(e);
            }
        };

        if !resp.content.trim().is_empty() {
            self.final_text = resp.content.trim().to_string();
        }

        let mut calls = resp.tool_calls.clone();
        if calls.is_empty() && resp.content.contains("<tool_call>") {
            let rescued = parse_inline_tool_calls(&resp.content);
            if !rescued.is_empty() {
                calls = rescued;
            }
        }
        if calls.is_empty() {
            return Ok(false);
        }

        self.messages.push(ChatMessage {
            role: "assistant".into(),
            content: if resp.content.is_empty() {
                None
            } else {
                Some(resp.content.clone())
            },
            tool_calls: Some(calls.clone()),
            tool_call_id: None,
            image_paths: Vec::new(),
        });

        for call in &calls {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            let result_text = self.run_tool_call(call, step).await;
            self.messages
                .push(text_message("tool", result_text, Some(call.id.clone())));
            if self.coordinator_finished() {
                return Ok(false);
            }
        }
        Ok(!self.coordinator_finished())
    }

    async fn run_tool_call(&mut self, call: &ToolCall, step: usize) -> String {
        let args: Value =
            serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
        let tool_name = call.function.name.as_str();
        match tool_name {
            "swarm_post" => match self.unfit_post_problems(&args) {
                Some(problems) => format!(
                    "NOT published: the file you cite is not valid ({}). Fix it with write_file and report again; if you abstain, do not cite the file.",
                    problems.join("; ")
                ),
                None => self.post_message(&args),
            },
            "swarm_read_board" => self.read_board(&args),
            "swarm_set_status" => {
                let st = str_arg(&args, "status").unwrap_or("working");
                self.emit_status(st, str_arg(&args, "summary").unwrap_or(""));
                format!("Status updated to {st}.")
            }
            "swarm_spawn_worker" if self.is_coordinator && self.allow_spawn => {
                self.spawn_worker(&args)
            }
            "swarm_spawn_batch" if self.is_coordinator && self.allow_spawn => {
                self.spawn_batch(&args)
            }
            "swarm_finish"
                if self.is_coordinator
                    && (!self.can_finish
                        || self.mentioned_targets.iter().any(|id| id != "coordinator")) =>
            {
                "There are pending or failed worker tasks. Resolve them before finishing.".into()
            }
            "swarm_finish" if self.is_coordinator => self.finish(&args),
            _ if !self.enabled_tools.iter().any(|name| name == tool_name) => {
                format!("Tool '{tool_name}' is disabled for this agent.")
            }
            _ => self.run_workspace_tool(step, tool_name, &args).await,
        }
    }

    /// Problems with the files a worker's message cites, when it must not be published.
    fn unfit_post_problems(&self, args: &Value) -> Option<Vec<String>> {
        if self.is_coordinator {
            return None;
        }
        let msg = str_arg(args, "message")?;
        let problems =
            unfit_claimed_files(self.workspace, self.required_files, self.file_format, msg);
        (!problems.is_empty()).then_some(problems)
    }

    fn emit_board_message(&self, entry: &SwarmBoardEntry) {
        (self.emit)(EngineEvent::SwarmBoardMessage {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            seq: entry.seq,
            from: entry.from.clone(),
            mentions: entry.mentions.clone(),
            content: entry.content.clone(),
            timestamp: entry.timestamp.clone(),
        });
    }

    fn post_message(&mut self, args: &Value) -> String {
        let msg = str_arg(args, "message").unwrap_or("").trim().to_string();
        let explicit_mentions = string_list(args.get("mentions"));
        let valid_ids_now = self.current_worker_ids();
        let mut mentions = extract_mentions(explicit_mentions, &msg, &valid_ids_now);
        if self.limit_mentions {
            // Coordinator settling: a note must not wake desks to redo their work.
            // Workers with peer messaging off: they report to the coordinator only.
            mentions.retain(|m| m == "coordinator");
        }
        self.note_mentions(&mentions);
        let entry = self.board.post(self.agent_id, mentions.clone(), &msg);
        self.posted_this_turn = true;
        self.emit_board_message(&entry);
        let targets = if mentions.is_empty() {
            String::new()
        } else {
            format!(
                " -> {}",
                mentions
                    .iter()
                    .map(|m| format!("@{m}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        (self.emit)(EngineEvent::NodeLog {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            node_title: self.node_title.to_string(),
            iteration: self.iteration,
            stream: LogStreamKind::Agent,
            text: format!("[Swarm @{}]{targets} {msg}", self.agent_id),
        });
        format!("Posted on board as seq #{}.", entry.seq)
    }

    fn read_board(&self, args: &Value) -> String {
        let since = args.get("since_seq").and_then(|v| v.as_u64()).unwrap_or(0);
        let entries = if self.is_coordinator {
            self.board.read_since(since)
        } else {
            self.board.read_since_for(since, self.agent_id)
        };
        if entries.is_empty() {
            "No new messages on the Swarm board.".to_string()
        } else {
            entries
                .iter()
                .map(|e| format!("[#{} @{}] {}", e.seq, e.from, e.content))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    fn emit_queued(&self, spec: &SwarmWorkerSpec, task: &str, empty_summary: &str) {
        (self.emit)(EngineEvent::SwarmAgentStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            agent_id: spec.id.clone(),
            agent_name: spec.name.clone(),
            role: spec.role.clone(),
            status: "queued".into(),
            summary: if task.is_empty() {
                empty_summary.into()
            } else {
                task.chars().take(80).collect()
            },
        });
    }

    fn spawn_worker(&mut self, args: &Value) -> String {
        let (spec, task) = {
            let mut guard = self
                .roster
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (spec, task) = worker_spec_from_args(args, "Specialist", guard.len());
            register_worker(&mut guard, &spec);
            (spec, task)
        };
        self.note_mentions(std::slice::from_ref(&spec.id));
        self.emit_queued(&spec, &task, "Assigned by the Coordinator");
        format!("Spawned worker @{} (role='{}').", spec.id, spec.role)
    }

    fn spawn_batch(&mut self, args: &Value) -> String {
        let items = args
            .get("workers")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut spawned = Vec::new();
        {
            let mut guard = self
                .roster
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for item in items.into_iter().take(200) {
                let (spec, task) = worker_spec_from_args(&item, "Worker", guard.len());
                register_worker(&mut guard, &spec);
                spawned.push((spec, task));
            }
        }
        for (spec, task) in &spawned {
            self.note_mentions(std::slice::from_ref(&spec.id));
            self.emit_queued(spec, task, "Queued in the pool");
        }
        let list_preview: Vec<String> = spawned
            .iter()
            .map(|(spec, _)| format!("@{}", spec.id))
            .collect();
        format!(
            "Batch spawned {} workers: {}",
            spawned.len(),
            list_preview.join(", ")
        )
    }

    /// Closes the swarm with the coordinator's summary; `None` when there is nothing to publish.
    fn publish_finish(&mut self, args: &Value) -> Option<()> {
        let summary = str_arg(args, "summary").unwrap_or("").trim().to_string();
        let final_summary = if summary.is_empty() {
            self.final_text.clone()
        } else {
            summary
        };
        if final_summary.is_empty() {
            return None;
        }
        self.board.set_finished(final_summary.clone());
        let entry = self.board.post(
            self.agent_id,
            Vec::new(),
            &format!("[DONE] {final_summary}"),
        );
        self.posted_this_turn = true;
        self.emit_board_message(&entry);
        self.emit_status("done", "Swarm completed");
        Some(())
    }

    fn finish(&mut self, args: &Value) -> String {
        match self.publish_finish(args) {
            Some(()) => "Swarm marked finished.".to_string(),
            None => "Provide a non-empty final summary.".into(),
        }
    }

    async fn run_workspace_tool(&self, step: usize, tool_name: &str, args: &Value) -> String {
        self.emit_status("working", &format!("Step {step}: {tool_name}"));
        let mut res = tools::execute_tool_result_cancellable(
            self.workspace,
            tool_name,
            args,
            Some(self.cancel),
        )
        .await
        .into_model_message();
        if res.len() > 8000 {
            let end = res.floor_char_boundary(8000);
            res = format!("{}\n... [truncated]", &res[..end]);
        }
        if tool_name == "write_file" {
            if let Some(warning) = self.deliverable_format_warning(args) {
                res.push_str(&warning);
            }
        }
        res
    }

    /// Warning to append when a required deliverable was written in the wrong format.
    fn deliverable_format_warning(&self, args: &Value) -> Option<String> {
        let (fmt, written) = (self.file_format?, str_arg(args, "path")?);
        let written_name = Path::new(written)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let is_deliverable = self
            .required_files
            .iter()
            .any(|r| Path::new(r).file_name().and_then(|n| n.to_str()) == Some(written_name));
        if !is_deliverable {
            return None;
        }
        let content = str_arg(args, "content").unwrap_or("");
        let why = validate_file_format(content, fmt)?;
        Some(format!(
            "\n⚠ INVALID FORMAT: {why}. Rewrite {written_name} with write_file following the exact format given in your instructions; until it is valid, your delivery does not count."
        ))
    }

    /// An agent that burned every step on exploration without posting or speaking gets one
    /// final reporting turn.
    fn needs_wrap_up(&self) -> bool {
        !self.posted_this_turn
            && self.final_text.is_empty()
            && !self.coordinator_finished()
            && !self.cancelled()
    }

    /// Forces one reporting turn with ONLY swarm coordination tools so the board never stays silent.
    async fn wrap_up(&mut self) -> Result<(), String> {
        self.emit_status("working", "Sintetizando entrega final...");
        self.messages.push(text_message(
            "user",
            if self.is_coordinator {
                "Exploration step limit reached. Publish your assignments now with `swarm_post(message, mentions)` or close with `swarm_finish(summary)`.".into()
            } else {
                "Exploration step limit reached. Summarise now what you found (files, lines, findings or blockers) and publish it with `swarm_post(message, mentions: [\"coordinator\"])`.".into()
            },
            None,
        ));
        let mut req = self.build_request(swarm_tool_definitions(
            self.is_coordinator,
            self.allow_spawn,
        ));
        // A report, not a deliverable: keep it short even when the model has a larger limit.
        if !self.is_cloud {
            req.max_tokens = Some(
                req.max_tokens
                    .map_or(WRAP_UP_MAX_TOKENS, |n| n.min(WRAP_UP_MAX_TOKENS)),
            );
        }
        let Ok(resp) = self.infer(req).await? else {
            return Ok(());
        };
        if !resp.content.trim().is_empty() {
            self.final_text = resp.content.trim().to_string();
        }
        let mut calls = resp.tool_calls;
        if calls.is_empty() && resp.content.contains("<tool_call>") {
            calls = parse_inline_tool_calls(&resp.content);
        }
        for call in calls {
            let args: Value =
                serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
            match call.function.name.as_str() {
                "swarm_post" => self.wrap_up_post(&args),
                "swarm_finish"
                    if self.is_coordinator
                        && self.can_finish
                        && self.mentioned_targets.iter().all(|id| id == "coordinator") =>
                {
                    let _ = self.publish_finish(&args);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn wrap_up_post(&mut self, args: &Value) {
        let msg = str_arg(args, "message").unwrap_or("").trim().to_string();
        if msg.is_empty() {
            return;
        }
        let explicit_mentions = string_list(args.get("mentions"));
        let valid_ids_now = self.current_worker_ids();
        let mentions = extract_mentions(explicit_mentions, &msg, &valid_ids_now);
        self.note_mentions(&mentions);
        let entry = self.board.post(self.agent_id, mentions, &msg);
        self.posted_this_turn = true;
        self.emit_board_message(&entry);
    }

    /// If the agent finished speaking without calling swarm_post, mirror its final response to
    /// the board so peers see it.
    fn mirror_final_text(&mut self) {
        if self.posted_this_turn || self.final_text.is_empty() {
            return;
        }
        let valid_ids_now = self.current_worker_ids();
        let inferred = extract_mentions(None, &self.final_text, &valid_ids_now);
        self.note_mentions(&inferred);
        let mentions = if !self.is_coordinator && inferred.is_empty() {
            vec!["coordinator".to_string()]
        } else {
            inferred
        };
        let entry = self.board.post(self.agent_id, mentions, &self.final_text);
        self.emit_board_message(&entry);
    }
}
