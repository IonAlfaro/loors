//! Makes room when a conversation is about to stop fitting in the model: the model itself sums up
//! what came before, and the newest steps stay as they were. A request is otherwise never
//! rewritten, only extended, so that caches keep working and recent Claude models accept it.

use super::*;

/// Asks for the summary, as the last message of the conversation to be summarised.
const SUMMARY_REQUEST: &str = "The conversation no longer fits, so everything above will be replaced by a summary that you write now. You will go on with the work from it alone, so do not call tools and do not answer the request: write only the summary. Be precise and complete, in the language of the conversation, under these headings:\n\
## Goal: what the user wants, with every condition and preference they gave, in their own words where the wording matters.\n\
## Decisions: what was decided and why, and what was tried and did not work.\n\
## State: what is done and what each changed file contains now that matters; names, paths, commands, values and errors exactly as they are.\n\
## Next: what remains, starting with the very next step, and any question the user has not answered.";

/// Below this window a summary would take too much of it.
const MIN_WINDOW_TO_SUMMARISE: u32 = 12_000;
/// Room for the answer when the conversation is sent to be summarised.
const SUMMARY_TOKENS: u32 = 6_000;
/// An answer shorter than this is not a summary.
const MIN_SUMMARY_CHARS: usize = 120;
/// Without a limit of its own, a cloud model with a huge window is not filled to the end: every
/// step pays for all of it again, and models lose track of what is far back.
const MAX_CLOUD_BUDGET: u32 = 300_000;

/// What replaced the beginning of a conversation, kept with it for the next turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDigest {
    pub text: String,
    /// The last message of the conversation it covers.
    pub through: String,
}

/// Token count at which the history of this turn is compacted.
pub(super) fn turn_compact_budget(
    session: &AgentSession,
    profile: &crate::inference::ModelTuningProfile,
    bounded_context: bool,
    context_size: u32,
) -> u32 {
    let target = if session.compact_at_tokens > 0 {
        session.compact_at_tokens
    } else {
        profile.compact_at_tokens
    };
    if bounded_context || context_size > 0 {
        let budget = local_compaction_threshold(context_size, target, Some(profile.max_tokens));
        if bounded_context || target > 0 {
            budget
        } else {
            budget.min(MAX_CLOUD_BUDGET)
        }
    } else {
        compaction_threshold(context_size, target)
    }
}

/// `tokens` from one scale to another: from what a model counts to what is estimated here.
fn rescale(tokens: usize, estimated: usize, counted: usize) -> usize {
    (tokens as u128 * estimated as u128 / counted.max(1) as u128) as usize
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Tokens of the conversation so far and whether the model's own tokenizer counted them.
    pub(super) async fn count_prompt(
        &self,
        request_tools: &[Value],
        reasoning_effort: Option<&str>,
    ) -> (usize, bool) {
        let estimated = chat_prompt_tokens(&self.llm_messages, chat_tool_bytes(request_tools));
        if let Some(port) = self.port {
            // The runtime lease acquired for the turn keeps the tokenizer and the generation on
            // the same loaded model.
            let counted = self
                .llama
                .count_chat_prompt(
                    port,
                    &self.llm_messages,
                    request_tools,
                    reasoning_effort,
                    Some(&self.cancel),
                )
                .await;
            if let Ok(Some(tokens)) = counted {
                return (tokens as usize, true);
            }
        }
        // A cloud model said how many tokens the previous request had.
        let Some((sent, counted)) = self.counted_request else {
            return (estimated, false);
        };
        let counted = counted.clamp(sent / 4, sent.saturating_mul(2)).max(1);
        (rescale(estimated, counted, sent), false)
    }

    /// Shortens the conversation when it takes more than its budget, `used` tokens.
    pub(super) async fn make_room(
        &mut self,
        used: usize,
        request_tools: &[Value],
        session: &mut AgentSession,
    ) {
        let tool_bytes = chat_tool_bytes(request_tools);
        let estimated = chat_prompt_tokens(&self.llm_messages, tool_bytes);
        let budget = rescale(self.effective_compact_budget as usize, estimated, used);
        let target = budget * 65 / 100;

        // Without losing anything first: what was read twice, and old reasoning.
        let mut lighter = self.llm_messages.clone();
        context::deduplicate_file_reads(&mut lighter);
        context::drop_reasoning(&mut lighter);
        if chat_prompt_tokens(&lighter, tool_bytes) <= target {
            self.llm_messages = lighter;
            return;
        }

        let fixed = chat_prompt_tokens(&self.llm_messages[..1], tool_bytes);
        let room = target.saturating_sub(fixed);
        let cut = context::cut_for(&self.llm_messages, room / 3);
        let dropped = chat_prompt_tokens(&self.llm_messages[1..cut], 0);
        // A summary is worth asking for only if there is something to forget.
        let summary = if dropped > budget / 5 {
            self.summarise(used, budget, request_tools, session).await
        } else {
            None
        };
        if let Some(summary) = summary {
            self.forget_before(cut, self.summary_digest(&summary, session));
            // It is asked after the message of this step is added, which is still empty.
            let through = session.messages.iter().rev().nth(1).map(|m| m.id.clone());
            let request = self.request.content.as_deref().unwrap_or_default();
            session.digest = self.digest.as_ref().zip(through).map(|(text, through)| {
                let request = truncate_chars(request, 4_000);
                HistoryDigest {
                    text: format!("{text}\n\nThe request being worked on then:\n{request}"),
                    through,
                }
            });
        } else {
            // The excerpts below and their frame.
            let limit = (budget / 8).clamp(80, 800);
            let cut = context::cut_for(&lighter, room.saturating_sub(limit * 3));
            self.llm_messages = lighter;
            if cut > 1 {
                let digest = self.excerpt_digest(cut, limit, session);
                self.forget_before(cut, digest);
            }
        }
        context::drop_reasoning(&mut self.llm_messages);
        // What is left may still be too much, such as a single huge result.
        compact_local_agent_messages(&mut self.llm_messages, tool_bytes, budget as u32);
    }

    fn forget_before(&mut self, cut: usize, digest: String) {
        self.request_at = context::replace_beginning(
            &mut self.llm_messages,
            cut,
            self.request_at,
            &self.request,
            &digest,
        );
        self.digest = Some(digest);
        // It went away with what was dropped, so it is said again if it still holds.
        self.turn_state_said.clear();
    }

    fn summary_digest(&self, summary: &str, session: &AgentSession) -> String {
        let mut text = format!(
            "[The earlier part of this conversation did not fit and was replaced by this summary, which you wrote. Files are on disk as you left them: read again what you need.]\n{summary}"
        );
        let files = context::changed_files(&session.messages);
        if !files.is_empty() {
            let shown = files[..files.len().min(60)].join(", ");
            text.push_str(&format!("\n\nFiles changed so far: {shown}"));
        }
        let todos = self.state.todo_items.lock().ok().and_then(|t| t.clone());
        if let Some(todos) = todos.and_then(|todos| serde_json::to_string(&todos).ok()) {
            text.push_str(&format!("\nTodo list: {todos}"));
        }
        text.push_str("\n[End of the summary]");
        text
    }

    /// What is kept without a summary: the previous one, if any, and some excerpts.
    fn excerpt_digest(&self, cut: usize, limit: usize, session: &AgentSession) -> String {
        let visible = self.llm_messages[cut..]
            .iter()
            .filter_map(|message| message.tool_call_id.clone())
            .collect();
        let previous = self.digest.as_deref().unwrap_or_default();
        let previous = truncate_chars(previous, limit * 4);
        let gap = if previous.is_empty() { "" } else { "\n\n" };
        let dropped = &self.llm_messages[1..cut];
        let mut text = format!(
            "{previous}{gap}{}",
            context::excerpts(dropped, &session.messages, &visible, limit)
        );
        let files = context::changed_files(&session.messages);
        if !files.is_empty() {
            let shown = truncate_chars(&files[..files.len().min(8)].join(", "), limit);
            text.push_str(&format!("\nRecently modified paths: {shown}"));
        }
        text
    }

    /// Asks the model to sum up the conversation. It is the same request as always with one more
    /// message, so that all of it comes from the cache.
    async fn summarise(
        &self,
        used: usize,
        budget: usize,
        request_tools: &[Value],
        session: &AgentSession,
    ) -> Option<String> {
        if (1..MIN_WINDOW_TO_SUMMARISE).contains(&self.context_size)
            || !self.state.reserve_inference()
        {
            return None;
        }
        (self.emit)(AgentChatEvent::HarnessProgress {
            session_id: session.id.clone(),
            phase: "compacting".into(),
            task_title: None,
            inferences: self.state.inference_count.load(Ordering::SeqCst),
            inference_limit: self.state.budget.total_inferences,
        });
        let mut messages = self.llm_messages.clone();
        let full = self.context_size as usize;
        let mut used = used;
        if full > 0 && used + SUMMARY_TOKENS as usize > full {
            // It was found out too late: only the ends of the results fit.
            context::drop_reasoning(&mut messages);
            let tool_bytes = chat_tool_bytes(request_tools);
            compact_local_agent_messages(&mut messages, tool_bytes, budget as u32);
            used = used * chat_prompt_tokens(&messages, tool_bytes)
                / chat_prompt_tokens(&self.llm_messages, tool_bytes).max(1);
            if used + SUMMARY_TOKENS as usize > full {
                return None;
            }
        }
        messages.push(ChatMessage::text("user", SUMMARY_REQUEST));
        let request = self.chat_request(messages, request_tools, used, session);
        let answer = if let Some(port) = self.port {
            self.llama
                .chat_stream(port, request, Some(&self.cancel), |_, _| {})
                .await
        } else {
            crate::inference::cloud::chat_stream_cloud(
                &session.model_path,
                request,
                Some(&self.cancel),
                |_, _| {},
            )
            .await
        };
        let answer = answer.ok()?;
        let summary = answer.content.trim();
        let whole = answer.finish_reason.as_deref() != Some("length");
        (whole && answer.tool_calls.is_empty() && summary.chars().count() >= MIN_SUMMARY_CHARS)
            .then(|| summary.to_string())
    }

    /// The model said that the conversation is too long for it: from now on its window is known.
    pub(super) fn learn_from_overflow(&mut self, error: &str, session: &AgentSession) -> bool {
        use crate::inference::cloud::{is_context_overflow, learn_window, window_in_error};
        if self.overflowed || !is_context_overflow(error) {
            return false;
        }
        self.overflowed = true;
        let (estimated, used) = self.last_request;
        let used = used.min(u32::MAX as usize) as u32;
        let said = window_in_error(error);
        if let Some(window) = said {
            learn_window(&session.model_path, window);
        }
        self.context_size = said.unwrap_or(used / 10 * 9);
        // It had at least that many tokens, whatever was estimated.
        self.counted_request = Some((estimated, said.unwrap_or(used) as usize));
        self.effective_compact_budget = turn_compact_budget(
            session,
            &self.profile,
            self.bounded_context,
            self.context_size,
        );
        true
    }
}
