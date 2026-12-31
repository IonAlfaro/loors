//! Defines agent sessions, events, and runtime state.

use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    Ask,
    AutoReview,
    FullAuto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionDecision {
    pub request_id: String,
    pub approved: bool,
    #[serde(default)]
    pub always_allow_tool: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDecision {
    pub request_id: String,
    pub answers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolCallRecord {
    pub id: String,
    pub name: String,
    pub args_json: String,
    pub status: String,
    pub output_preview: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub previous_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_expected_state: Option<String>,
    #[serde(default)]
    pub file_existed: bool,
    #[serde(default)]
    pub diff_preview: Option<String>,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub removed_lines: usize,
    #[serde(default)]
    pub screenshot_path: Option<String>,
    #[serde(default)]
    pub cursor_x: Option<f64>,
    #[serde(default)]
    pub cursor_y: Option<f64>,
    #[serde(default)]
    pub undone: bool,
}

impl AgentToolCallRecord {
    pub(super) fn apply_tool_result(&mut self, result: ToolResult) -> String {
        self.status = result.status.record_status().into();
        self.exit_code = result.exit_code;
        self.duration_ms = result.duration_ms;
        result.into_message()
    }

    pub(super) fn successful_command(&self) -> bool {
        self.name == "run_cmd"
            && self.status == "success"
            && self.exit_code == Some(0)
            && !self.status_hides_failure(&self.output_preview)
    }

    /// An exit code of 0 that only belongs to `tail` or `head`, while the output shows failures.
    pub(super) fn status_hides_failure(&self, output: &str) -> bool {
        self.name == "run_cmd"
            && self.exit_code == Some(0)
            && exit_status_masked(&command_identity(&self.args_json))
            && output_shows_failure(output)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    /// What the command that the user wrote in `content` asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<String>,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub tool_calls: Vec<AgentToolCallRecord>,
    pub timestamp: u64,
    #[serde(default)]
    pub inference_ms: Option<u64>,
    #[serde(default)]
    pub first_token_ms: Option<u64>,
    /// How long the model spent writing its reasoning.
    #[serde(default)]
    pub thinking_ms: Option<u64>,
    #[serde(default)]
    pub tokens_per_second: Option<f64>,
    #[serde(default)]
    pub prefill_ms: Option<f64>,
    #[serde(default)]
    pub generation_ms: Option<f64>,
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub context_capacity: Option<u32>,
    /// How the work of the turn was checked; on its last message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<WorkCheck>,
}

impl AgentChatMessage {
    /// The text as the model reads it.
    pub(super) fn text_for_model(&self) -> &str {
        self.expanded.as_deref().unwrap_or(&self.content)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSession {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub model_path: String,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default = "default_true")]
    pub use_rag: bool,
    #[serde(default)]
    pub compact_at_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_limits: Option<AgentLimits>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// The model for subagents and for reviewing commands; `None` is the session's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_model: Option<String>,
    /// The command that checks the work of each turn; `None` finds it and `"off"` makes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_check: Option<String>,
    /// `false` leaves what the agent edits as it wrote it; otherwise the project's formatter
    /// goes over it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_edits: Option<bool>,
    /// Set in the session of a worker. It is not kept with it, nor taken from outside.
    #[serde(skip)]
    pub works_for: Option<WorksFor>,
    /// Editor-provided MCP credentials exist only for this turn.
    #[serde(skip)]
    pub(crate) editor_mcp: Vec<crate::mcp::McpServerConfig>,
    /// How many times a request may be tried until its check passes.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub attempts: u32,
    /// What replaced the beginning of the conversation when it no longer fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<HistoryDigest>,
    /// What going back to an earlier message took out, until the next one is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewound: Option<Box<Rewound>>,
    #[serde(default)]
    pub enabled_skills: Vec<String>,
    #[serde(default)]
    pub pinned_files: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub allowed_session_tools: Vec<String>,
    #[serde(default)]
    pub messages: Vec<AgentChatMessage>,
    #[serde(default)]
    pub execution_checkpoint: Option<serde_json::Value>,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub revision: u64,
}

fn one() -> u32 {
    1
}

fn is_one(attempts: &u32) -> bool {
    *attempts == 1
}

pub(super) fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionSummary {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub updated_at: u64,
    pub message_count: usize,
    pub recovery_available: bool,
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTodoItem {
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentChatEvent {
    Token {
        session_id: String,
        message_id: String,
        is_thinking: bool,
        token: String,
    },
    HarnessProgress {
        session_id: String,
        task_title: Option<String>,
        phase: String,
        inferences: usize,
        inference_limit: usize,
    },
    /// Prompt evaluation (prefill) progress of a local model, before its first token.
    PromptProgress {
        session_id: String,
        processed: u64,
        total: u64,
        cache: u64,
    },
    TodoUpdated {
        session_id: String,
        items: Vec<AgentTodoItem>,
    },
    ToolStarted {
        session_id: String,
        message_id: String,
        call: AgentToolCallRecord,
    },
    /// The end of what a running command has printed so far. Only for showing it: the call's
    /// result carries the output itself.
    ToolOutput {
        session_id: String,
        call_id: String,
        tail: String,
    },
    ToolFinished {
        session_id: String,
        message_id: String,
        call: AgentToolCallRecord,
    },
    PermissionRequested {
        request_id: String,
        session_id: String,
        message_id: String,
        call_id: String,
        tool_name: String,
        summary: String,
        preview: String,
        /// What "always allow" would allow, as it is kept in the session and as it is shown.
        /// Empty when this has to be asked every time.
        allowances: Vec<String>,
        always: Vec<String>,
        /// The worker that wants to do it, when it is not the agent itself.
        #[serde(skip_serializing_if = "Option::is_none")]
        asked_by: Option<String>,
    },
    WorkerUpdated {
        session_id: String,
        worker: WorkerView,
    },
    QuestionRequested {
        session_id: String,
        call_id: String,
        request_id: String,
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
    },
    ArtifactUpdated {
        session_id: String,
        title: String,
        path: String,
        kind: String,
        content: String,
    },
    ContextUsage {
        session_id: String,
        model_path: String,
        used_tokens: usize,
        max_tokens: u32,
        compact_at_tokens: u32,
    },
    /// A message the user sent during the turn reached the model; it is now in the
    /// conversation, before the next assistant message.
    UserMessageInjected {
        session_id: String,
        message: AgentChatMessage,
    },
    TurnFinished {
        session_id: String,
        status: String,
        context_used_chars: usize,
        context_max_tokens: u32,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        check: Option<WorkCheck>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMemoryFileInfo {
    pub name: String,
    pub rel_path: String,
    pub content: String,
    pub size_bytes: usize,
}

#[derive(Default)]
pub struct AgentChatState {
    pub(super) turns: Mutex<HashMap<String, Arc<AgentTurnState>>>,
    #[cfg(windows)]
    pub(crate) isolated_reviews: crate::tools::commands::pending_review::Registry,
    pub(super) reviewing_sessions: Mutex<HashSet<String>>,
    #[cfg(windows)]
    pub(super) desktop_isolated_enabled: bool,
    /// Someone sits at the app, so a question waits for them instead of expiring.
    pub(super) person_present: bool,
}

impl AgentChatState {
    // The headless server uses Default and must not open native dialogs
    // or advertise the desktop-only isolated review tool.
    pub(crate) fn desktop() -> Self {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut state = Self {
            person_present: true,
            ..Self::default()
        };
        #[cfg(windows)]
        {
            state.desktop_isolated_enabled = true;
        }
        state
    }

    #[cfg(windows)]
    pub(super) fn register_isolated_changes(
        &self,
        session: &str,
        turn: &AgentTurnState,
        pending: crate::tools::commands::PendingAppContainerLifecycle,
    ) -> Result<usize, String> {
        let turns = self.turns.lock().map_err(|_| "Agent lock poisoned")?;
        if !self.desktop_isolated_enabled
            || turn.cancel.load(Ordering::Acquire)
            || !turns
                .get(session)
                .is_some_and(|active| std::ptr::eq(active.as_ref(), turn))
        {
            return Err("Isolated execution cancelled or expired".into());
        }
        self.isolated_reviews
            .register_lifecycle(session, pending)
            .map(|items| items.len())
            .map_err(|_| "Unable to register isolated changes".into())
    }

    pub fn is_running(&self) -> bool {
        self.turns.lock().map_or(true, |turns| !turns.is_empty())
    }

    pub(super) fn begin_turn(
        &self,
        id: &str,
        budget: HarnessBudget,
    ) -> Result<Arc<AgentTurnState>, String> {
        let mut turns = self.turns.lock().map_err(|_| "Agent lock poisoned")?;
        if turns.contains_key(id) {
            return Err("This conversation already has an active turn.".into());
        }
        // A new turn must not inherit write proposals from an older turn,
        // or overlap a native review/write in this conversation.
        if self
            .reviewing_sessions
            .lock()
            .map_err(|_| "Session reservation lock poisoned")?
            .contains(id)
        {
            return Err("Finish modifying this conversation before starting another turn.".into());
        }
        #[cfg(windows)]
        let receipt = self.isolated_reviews.take_receipt(id).map_err(|_| {
            "Apply or reject the pending isolated changes before starting another turn."
        })?;
        let turn = Arc::new(AgentTurnState {
            budget,
            #[cfg(windows)]
            isolated_receipt: Mutex::new(receipt),
            ..Default::default()
        });
        turns.insert(id.to_owned(), turn.clone());
        Ok(turn)
    }

    pub fn with_idle_session<T>(
        &self,
        id: &str,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.reserve_idle_session(id, operation)
    }

    // Reserve only this session. Do not hold the global turns mutex across
    // a native confirmation dialog or a filesystem write.
    #[cfg(windows)]
    pub(crate) fn with_idle_review<T>(
        &self,
        id: &str,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.reserve_idle_session(id, operation)
    }

    pub(super) fn reserve_idle_session<T>(
        &self,
        id: &str,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        {
            let turns = self.turns.lock().map_err(|_| "Agent lock poisoned")?;
            if turns.contains_key(id) {
                return Err("Conversation is running.".into());
            }
            let mut reviewing = self
                .reviewing_sessions
                .lock()
                .map_err(|_| "Review lock poisoned")?;
            if !reviewing.insert(id.to_owned()) {
                return Err("Review already active.".into());
            }
        }
        struct Reservation<'a> {
            sessions: &'a Mutex<HashSet<String>>,
            id: &'a str,
        }
        impl Drop for Reservation<'_> {
            fn drop(&mut self) {
                if let Ok(mut sessions) = self.sessions.lock() {
                    sessions.remove(self.id);
                }
            }
        }
        let _reservation = Reservation {
            sessions: &self.reviewing_sessions,
            id,
        };
        operation()
    }

    pub fn stop_turn(&self, id: Option<&str>) {
        if let Ok(turns) = self.turns.lock() {
            #[cfg(windows)]
            match id {
                Some(session) => self.isolated_reviews.clear_session(session),
                None => self.isolated_reviews.clear_all(),
            }
            for (session_id, turn) in turns.iter() {
                let asked = |id| session_id == id || super::workers::is_worker_of(session_id, id);
                if id.is_none_or(asked) {
                    turn.cancel.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    // Call while holding the idle-session gate when saved conversation
    // state is replaced or deleted, so stale write reviews cannot survive.
    pub(crate) fn invalidate_isolated_reviews(&self, id: &str) {
        #[cfg(windows)]
        self.isolated_reviews.clear_session(id);
        #[cfg(not(windows))]
        let _ = id;
    }

    pub(super) fn get_turn(&self, id: Option<&str>) -> Result<Arc<AgentTurnState>, String> {
        let turns = self.turns.lock().map_err(|_| "Agent lock poisoned")?;
        let turn = match id {
            Some(id) => turns.get(id),
            None => {
                let mut own = turns.iter().filter(|(id, _)| {
                    !turns
                        .keys()
                        .any(|boss| super::workers::is_worker_of(id, boss))
                });
                own.next()
                    .filter(|_| own.next().is_none())
                    .map(|(_, turn)| turn)
            }
        };
        turn.cloned()
            .ok_or_else(|| "Specify an active conversation.".into())
    }

    pub fn resolve_question(
        &self,
        id: Option<&str>,
        decision: QuestionDecision,
    ) -> Result<(), String> {
        self.get_turn(id)?.resolve_question(decision)
    }

    pub fn resolve_permission(
        &self,
        id: Option<&str>,
        decision: PermissionDecision,
    ) -> Result<(), String> {
        self.get_turn(id)?.resolve_permission(decision)
    }

    /// The permission or question the turn of a conversation is waiting on, if any.
    pub fn pending_request(&self, id: &str) -> Option<AgentChatEvent> {
        self.get_turn(Some(id)).ok()?.awaiting.lock().ok()?.clone()
    }

    /// Hands a message to the running turn of a conversation. `Ok(false)` when no turn runs
    /// or it is ending: the message should then be sent as a turn of its own.
    pub fn steer_turn(&self, session_id: &str, id: String, text: String) -> Result<bool, String> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err("The message is empty.".into());
        }
        Ok(self
            .get_turn(Some(session_id))
            .is_ok_and(|turn| turn.steer(id, text)))
    }

    /// Takes back a steering message the model has not seen yet.
    pub fn unsteer_turn(&self, session_id: &str, id: &str) -> bool {
        self.get_turn(Some(session_id))
            .is_ok_and(|turn| turn.unsteer(id))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentLimits {
    pub(super) iterations: Option<usize>,
    pub(super) total_inferences: Option<usize>,
    pub(super) identical_results: Option<usize>,
    pub(super) recovery_attempts: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct HarnessBudget {
    pub(super) iterations: usize,
    pub(super) total_inferences: usize,
    pub(super) identical_results: usize,
    pub(super) recovery_attempts: usize,
}

impl Default for HarnessBudget {
    fn default() -> Self {
        Self::resolve(AgentLimits::default())
    }
}

impl HarnessBudget {
    pub(super) fn resolve(limits: AgentLimits) -> Self {
        fn read(value: Option<usize>, name: &str, default: usize, min: usize, max: usize) -> usize {
            value
                .or_else(|| {
                    std::env::var(name)
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok())
                })
                .unwrap_or(default)
                .clamp(min, max)
        }
        Self {
            iterations: read(limits.iterations, "LOORS_AGENT_ITERATIONS", 100, 1, 200),
            total_inferences: read(
                limits.total_inferences,
                "LOORS_AGENT_TOTAL_INFERENCES",
                300,
                1,
                1000,
            ),
            identical_results: read(
                limits.identical_results,
                "LOORS_AGENT_IDENTICAL_RESULTS",
                4,
                2,
                20,
            ),
            recovery_attempts: read(
                limits.recovery_attempts,
                "LOORS_AGENT_RECOVERY_ATTEMPTS",
                2,
                0,
                10,
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct AgentTurnState {
    pub(super) budget: HarnessBudget,
    pub(super) inference_count: std::sync::atomic::AtomicUsize,
    pub(super) subagent_parallelism: std::sync::atomic::AtomicUsize,
    pub(super) context_capacity: std::sync::atomic::AtomicU32,
    pub(super) reasoning_effort: Mutex<Option<String>>,
    /// The latest todo list the model sent, kept with an approved plan so it can resume.
    pub(super) todo_items: Mutex<Option<Vec<AgentTodoItem>>>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) pending_permission: Mutex<Option<(String, oneshot::Sender<PermissionDecision>)>>,
    /// Held while somebody is asked, because workers ask in the turn they work for.
    pub(super) asking: tokio::sync::Mutex<()>,
    pub(super) pending_question: Mutex<Option<(String, oneshot::Sender<QuestionDecision>)>>,
    /// The permission or question the turn is waiting on, as it was sent, for a client that
    /// lost the event.
    pub(super) awaiting: Mutex<Option<AgentChatEvent>>,
    /// Messages the user sent while the turn runs, delivered at the model's next step.
    pub(super) steering: Mutex<SteeringInbox>,
    /// The sites a subagent may open, as the conversation stands when it is started.
    pub(super) sites: Mutex<SitePolicy>,
    #[cfg(windows)]
    pub(super) isolated_receipt:
        Mutex<Option<crate::tools::commands::pending_review::ReviewReceipt>>,
}

/// A message the user typed while the agent was working.
#[derive(Debug, Clone)]
pub(super) struct SteeringNote {
    pub(super) id: String,
    pub(super) text: String,
}

/// Steering waiting for the next model step. Once the turn stops taking it, `closed` is set
/// and new messages are refused, so the caller can send them as the next turn instead.
#[derive(Debug, Default)]
pub(super) struct SteeringInbox {
    pub(super) pending: Vec<SteeringNote>,
    pub(super) closed: bool,
}

impl AgentTurnState {
    /// Keeps the request the turn waits on, or forgets it with `None` once it is settled.
    pub(super) fn set_awaiting(&self, request: Option<AgentChatEvent>) {
        if let Ok(mut slot) = self.awaiting.lock() {
            *slot = request;
        }
    }

    /// Queues a message for the running turn; `false` once the turn no longer takes any.
    pub(super) fn steer(&self, id: String, text: String) -> bool {
        let Ok(mut inbox) = self.steering.lock() else {
            return false;
        };
        if inbox.closed || self.cancel.load(Ordering::SeqCst) {
            return false;
        }
        inbox.pending.push(SteeringNote { id, text });
        true
    }

    /// Takes back a message that has not reached the model yet; `true` if it was still waiting.
    pub(super) fn unsteer(&self, id: &str) -> bool {
        let Ok(mut inbox) = self.steering.lock() else {
            return false;
        };
        let before = inbox.pending.len();
        inbox.pending.retain(|note| note.id != id);
        inbox.pending.len() != before
    }

    pub(super) fn has_steering(&self) -> bool {
        self.steering
            .lock()
            .is_ok_and(|inbox| !inbox.closed && !inbox.pending.is_empty())
    }

    pub(super) fn take_steering(&self) -> Vec<SteeringNote> {
        self.steering
            .lock()
            .map(|mut inbox| std::mem::take(&mut inbox.pending))
            .unwrap_or_default()
    }

    /// Stops taking messages; returns any that never reached the model.
    pub(super) fn close_steering(&self) -> Vec<SteeringNote> {
        self.steering
            .lock()
            .map(|mut inbox| {
                inbox.closed = true;
                std::mem::take(&mut inbox.pending)
            })
            .unwrap_or_default()
    }

    pub(super) fn reserve_inference(&self) -> bool {
        let mut used = self.inference_count.load(Ordering::SeqCst);
        loop {
            if used >= self.budget.total_inferences {
                return false;
            }
            match self.inference_count.compare_exchange_weak(
                used,
                used + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => used = actual,
            }
        }
    }

    pub fn resolve_question(&self, decision: QuestionDecision) -> Result<(), String> {
        let mut slot = self
            .pending_question
            .lock()
            .map_err(|_| "Question lock poisoned".to_string())?;
        if slot
            .as_ref()
            .is_some_and(|(id, _)| id != &decision.request_id)
        {
            return Err("Question request ID mismatch".into());
        }
        let Some((_, tx)) = slot.take() else {
            return Err("No pending question to answer.".to_string());
        };
        tx.send(decision)
            .map_err(|_| "Question channel already closed.".to_string())
    }

    pub fn resolve_permission(&self, decision: PermissionDecision) -> Result<(), String> {
        let mut perm = self
            .pending_permission
            .lock()
            .map_err(|_| "Permission lock poisoned".to_string())?;
        if perm
            .as_ref()
            .is_some_and(|(id, _)| id != &decision.request_id)
        {
            return Err("Permission request ID mismatch".into());
        }
        if let Some((_, tx)) = perm.take() {
            tx.send(decision)
                .map_err(|_| "Permission request expired".to_string())
        } else {
            Err("There is no pending permission request.".to_string())
        }
    }
}

#[cfg(test)]
mod steering_tests {
    use super::*;

    fn running(state: &AgentChatState, id: &str) -> Arc<AgentTurnState> {
        state.begin_turn(id, HarnessBudget::default()).unwrap()
    }

    #[test]
    fn a_message_for_a_running_turn_waits_for_its_next_step() {
        let state = AgentChatState::default();
        let turn = running(&state, "s1");
        assert_eq!(
            state.steer_turn("s1", "m1".into(), "  use pnpm ".into()),
            Ok(true)
        );
        assert!(turn.has_steering());
        let notes = turn.take_steering();
        assert_eq!(notes.len(), 1);
        assert_eq!(
            (notes[0].id.as_str(), notes[0].text.as_str()),
            ("m1", "use pnpm")
        );
        assert!(!turn.has_steering());
    }

    #[test]
    fn a_message_can_be_taken_back_until_the_model_reads_it() {
        let state = AgentChatState::default();
        let turn = running(&state, "s1");
        state.steer_turn("s1", "m1".into(), "a".into()).unwrap();
        state.steer_turn("s1", "m2".into(), "b".into()).unwrap();
        assert!(state.unsteer_turn("s1", "m1"));
        assert!(!state.unsteer_turn("s1", "m1"));
        let left: Vec<_> = turn.take_steering().into_iter().map(|n| n.id).collect();
        assert_eq!(left, ["m2"]);
    }

    #[test]
    fn an_ending_or_stopped_turn_refuses_messages_so_they_become_the_next_turn() {
        let state = AgentChatState::default();
        let turn = running(&state, "s1");
        state.steer_turn("s1", "m1".into(), "late".into()).unwrap();
        let undelivered = turn.close_steering();
        assert_eq!(undelivered.len(), 1);
        assert_eq!(
            state.steer_turn("s1", "m2".into(), "later".into()),
            Ok(false)
        );
        assert!(!turn.has_steering());

        let other = running(&state, "s2");
        state.stop_turn(Some("s2"));
        assert_eq!(state.steer_turn("s2", "m3".into(), "x".into()), Ok(false));
        assert!(!other.has_steering());
    }

    #[test]
    fn a_turn_dropped_halfway_is_told_to_stop() {
        let state = AgentChatState::default();
        let turn = running(&state, "s1");
        drop(super::super::TurnGuard(&state, "s1".into()));
        assert!(turn.cancel.load(Ordering::SeqCst));
        assert!(!state.is_running());
        assert!(state.pending_request("s1").is_none());
    }

    #[test]
    fn no_turn_means_no_steering_and_empty_text_is_an_error() {
        let state = AgentChatState::default();
        assert_eq!(
            state.steer_turn("none", "m1".into(), "hi".into()),
            Ok(false)
        );
        let _turn = running(&state, "s1");
        assert!(state.steer_turn("s1", "m1".into(), "   ".into()).is_err());
    }
}
