//! Several attempts at one request. When the project's check does not pass at the end, what was
//! done is undone and the agent begins again from the same files with a clean conversation,
//! knowing only how the last attempt went wrong. The first attempt that passes stays.

pub(super) mod project_copy;

use super::*;
use project_copy::ProjectCopy;

/// The most attempts a request may have.
pub(super) const MAX_ATTEMPTS: usize = 4;
/// How much of what an attempt said and of its failure the next one is told.
const MAX_TOLD: usize = 4_000;

pub(super) struct Attempts {
    most: usize,
    /// Which one is under way, from 1.
    now: usize,
    start: Option<Start>,
    copy: Option<Result<Arc<ProjectCopy>, String>>,
}

/// How things were before the first attempt.
struct Start {
    llm_messages: Vec<ChatMessage>,
    request_at: usize,
    digest: Option<String>,
    saved_digest: Option<HistoryDigest>,
    turn_state_said: String,
    command_verification: TurnCommandVerification,
    /// The first message of the attempt under way.
    first_message: usize,
    tasks: HashSet<String>,
}

impl Attempts {
    pub(super) fn of(session: &AgentSession, work_mode: AgentWorkMode) -> Self {
        let most = if work_mode == AgentWorkMode::Agent && work_check::check_applies(session) {
            (session.attempts as usize).clamp(1, MAX_ATTEMPTS)
        } else {
            1
        };
        Self {
            most,
            now: 1,
            start: None,
            copy: None,
        }
    }

    pub(super) fn now(&self) -> usize {
        self.now
    }
}

/// Where the files of undone attempts are kept.
pub(super) fn attempts_dir(session_id: &str) -> PathBuf {
    crate::paths::loors_data_dir()
        .join("attempts")
        .join(session_id)
}

/// What an attempt said at its end.
fn last_answer(messages: &[AgentChatMessage]) -> String {
    let answers = messages
        .iter()
        .rev()
        .filter(|message| message.role == "assistant");
    let said = answers
        .map(|message| message.content.trim())
        .find(|text| !text.is_empty())
        .unwrap_or("I did not get to the end.");
    truncate_chars(said, MAX_TOLD)
}

fn running_tasks(session_id: &str) -> HashSet<String> {
    let tasks = crate::tools::list_bg_tasks(session_id).into_iter();
    tasks
        .filter(|task| task.running)
        .map(|task| task.id)
        .collect()
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Keeps what a second attempt would begin from.
    pub(super) fn remember_start(&mut self, session: &AgentSession) {
        if self.attempts.most < 2 {
            return;
        }
        self.attempts.start = Some(Start {
            llm_messages: self.llm_messages.clone(),
            request_at: self.request_at,
            digest: self.digest.clone(),
            saved_digest: session.digest.clone(),
            turn_state_said: self.turn_state_said.clone(),
            command_verification: self.command_verification.clone(),
            first_message: session.messages.len().saturating_sub(1),
            tasks: running_tasks(&session.id),
        });
    }

    /// Keeps the files as they are before anything changes them.
    pub(super) async fn copy_before_change(&mut self, root: PathBuf) {
        if self.attempts.most < 2 || self.attempts.copy.is_some() {
            return;
        }
        let copy = tokio::task::spawn_blocking(move || ProjectCopy::take(&root)).await;
        let copy = copy.unwrap_or_else(|error| Err(error.to_string()));
        self.attempts.copy = Some(copy.map(Arc::new));
    }

    /// Why this attempt is not good enough, when another one may do better.
    fn attempt_failure(&self) -> Option<String> {
        if self.cancel.load(Ordering::SeqCst) || self.isolated_review_pending {
            return None;
        }
        let spent = match self.execution.outcome() {
            TurnOutcome::StepLimit => true,
            TurnOutcome::Incomplete => {
                self.stagnant
                    || self.state.inference_count.load(Ordering::SeqCst)
                        >= self.state.budget.total_inferences
            }
            _ => false,
        };
        self.check
            .failure()
            .or_else(|| spent.then(|| "It did not get to the end.".to_owned()))
    }

    /// Undoes an attempt that did not pass and gets ready for the next one. `false` when the
    /// turn is over: it passed, there are no attempts left or it cannot be undone.
    pub(super) async fn start_over(&mut self, session: &mut AgentSession) -> bool {
        let now = self.attempts.now;
        if now >= self.attempts.most {
            return false;
        }
        let (Some(reason), Some(copy)) = (self.attempt_failure(), self.attempts.copy.clone())
        else {
            return false;
        };
        let Some(mut start) = self.attempts.start.take() else {
            return false;
        };
        self.dismiss_workers(session).await;
        let undone = match copy {
            Ok(copy) => self.undo_attempt(copy, &start, session).await,
            Err(why) => Err(why),
        };
        let most = self.attempts.most;
        let (changed, aside) = match undone {
            Ok(undone) => undone,
            Err(why) => {
                let note = format!("Attempt {now} of {most} did not pass, and Loors could not begin another one: {why}.");
                self.note_attempt(session, &note);
                return false;
            }
        };
        let note = format!(
            "Attempt {now} of {most} did not pass: {reason} The files are again as they were, and what it had written is kept in {}. Beginning again.",
            aside.display()
        );
        let said = last_answer(&session.messages[start.first_message..]);
        self.note_attempt(session, &note);

        let mut told: Vec<String> = session.messages[start.first_message..]
            .iter()
            .filter(|message| message.role == "user")
            .map(|message| format!("{}\n{}", context::SENT_WHILE_WORKING, message.content))
            .collect();
        told.push(self.lesson(&reason, &changed));
        start.first_message = session.messages.len();
        self.begin_attempt(&start, session);
        self.push_chat_text("assistant", said);
        self.push_chat_text("user", told.join("\n\n"));
        self.attempts.start = Some(start);
        self.attempts.now += 1;
        true
    }

    /// Puts the project back and marks the edits as undone. Returns the files that had changed
    /// and where they are kept.
    async fn undo_attempt(
        &self,
        copy: Arc<ProjectCopy>,
        start: &Start,
        session: &mut AgentSession,
    ) -> Result<(Vec<String>, PathBuf), String> {
        let started: Vec<String> = running_tasks(&session.id)
            .into_iter()
            .filter(|task| !start.tasks.contains(task))
            .collect();
        for task in &started {
            crate::tools::kill_bg_task(&session.id, task);
        }
        // They may hold files open until they are gone.
        for _ in 0..20 {
            let running = running_tasks(&session.id);
            if !started.iter().any(|task| running.contains(task)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let last = session.messages.last().map_or("", |message| &message.id);
        let aside = attempts_dir(&session.id).join(last);
        let folder = aside.clone();
        let changed = tokio::task::spawn_blocking(move || copy.restore(&folder))
            .await
            .map_err(|error| error.to_string())??;
        for call in session.messages[start.first_message..]
            .iter_mut()
            .flat_map(|message| &mut message.tool_calls)
            .filter(|call| call.file_path.is_some() && call.status == "success")
        {
            call.undone = true;
        }
        Ok((changed, aside))
    }

    /// What the next attempt is told of this one.
    fn lesson(&self, reason: &str, changed: &[String]) -> String {
        let mut told = format!(
            "[Loors] That was your answer after a whole attempt at this, which has been undone: every file is again as it was before it. It failed: {reason}\nFiles it had changed: {}.\n",
            changed.join(", "),
        );
        if let Some(output) = &self.check.failure_output {
            told.push_str(&format!(
                "\nHow the check failed:\n{}\n",
                truncate_chars(output, MAX_TOLD)
            ));
        }
        told.push_str("\nBegin again from the request. Look at the code yourself instead of trusting what that attempt believed, and do otherwise what went wrong.");
        told
    }

    /// Shows a line of Loors at the end of the attempt.
    fn note_attempt(&self, session: &mut AgentSession, note: &str) {
        let Some(last) = session.messages.last_mut() else {
            return;
        };
        let shown = format!("\n\n[Agent: {note}]");
        last.content.push_str(&shown);
        (self.emit)(AgentChatEvent::Token {
            session_id: session.id.clone(),
            message_id: last.id.clone(),
            is_thinking: false,
            token: shown,
        });
    }

    /// The turn as it was at its start. What the user refused stays refused, and each attempt
    /// has the whole of the limits.
    fn begin_attempt(&mut self, start: &Start, session: &mut AgentSession) {
        self.llm_messages = start.llm_messages.clone();
        self.request_at = start.request_at;
        self.digest = start.digest.clone();
        session.digest = start.saved_digest.clone();
        self.turn_state_said = start.turn_state_said.clone();
        self.command_verification = start.command_verification.clone();
        self.max_steps += self.state.budget.iterations;
        self.execution = ExecutionState::new(self.state.budget.iterations);
        self.state.inference_count.store(0, Ordering::SeqCst);
        self.check = WorkCheckState::default();
        self.last_request = (0, 0);
        self.counted_request = None;
        self.degenerate_retries = 0;
        self.failed_commands.clear();
        self.streamed_downloads.clear();
        self.last_call_sig.clear();
        self.repeat_count = 0;
        self.observed_results.clear();
        self.prefetched.clear();
        self.rejected_tool_recoveries = 0;
        self.replans = 0;
        self.retried_tool_summary = false;
        self.stagnant = false;
        self.unchecked_edits = false;
        self.used_chars = 0;
        self.verify_reminded = false;
        self.wrapping_up = false;
        if let Ok(mut items) = self.state.todo_items.lock() {
            *items = None;
        }
        (self.emit)(AgentChatEvent::TodoUpdated {
            session_id: session.id.clone(),
            items: Vec::new(),
        });
    }
}
