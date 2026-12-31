//! The conversation with the model as it was at the end of a turn, so that the next one goes on
//! from there: with everything that was read, with the model's reasoning and with what the
//! provider or the local runtime has in its cache. The saved session holds only a short version
//! of it, used when the application was closed in between.

use super::*;
use std::collections::VecDeque;

const MAX_CONVERSATIONS: usize = 16;
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Conversation {
    session_id: String,
    model_path: String,
    /// The last message of the session when it was kept, and how many there were.
    last_message: String,
    count: usize,
    undone: usize,
    /// The system prompt without what changes by itself, to know if it still says the same.
    pub(super) rules: String,
    pub(super) tools: String,
    pub(super) visible_tools: Vec<String>,
    pub(super) digest: Option<String>,
    pub(super) turn_state_said: String,
    pub(super) messages: Vec<ChatMessage>,
}

static KEPT: Mutex<VecDeque<Conversation>> = Mutex::new(VecDeque::new());

fn kept() -> std::sync::MutexGuard<'static, VecDeque<Conversation>> {
    KEPT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn undone_calls(session: &AgentSession) -> usize {
    let calls = session.messages.iter().flat_map(|m| &m.tool_calls);
    calls.filter(|call| call.undone).count()
}

/// Every call has its result, so that a provider accepts the conversation.
fn is_complete(messages: &[ChatMessage]) -> bool {
    messages.iter().enumerate().all(|(at, message)| {
        let mut calls = message.tool_calls.iter().flatten();
        let results = || messages[at + 1..].iter().take_while(|m| m.role == "tool");
        calls.all(|call| results().any(|m| m.tool_call_id.as_ref() == Some(&call.id)))
    })
}

pub(super) fn forget_conversation(session_id: &str) {
    kept().retain(|conversation| conversation.session_id != session_id);
}

/// What the parts of a request that come before the messages said.
pub(super) struct Beginning {
    pub(super) rules: String,
    pub(super) tools: String,
}

impl Conversation {
    /// Takes the conversation that `session`, with a new request and the empty message that will
    /// answer it, goes on from.
    pub(super) fn take(session: &AgentSession) -> Option<Self> {
        let earlier = session.messages.len().checked_sub(2)?;
        let last = session.messages[..earlier].last()?;
        let mut kept = kept();
        let at = kept.iter().position(|c| c.session_id == session.id)?;
        let conversation = kept.remove(at)?;
        (conversation.last_message == last.id
            && conversation.count == earlier
            && conversation.undone == undone_calls(session))
        .then_some(conversation)
    }

    /// The messages to go on from, after the system prompt `system`. When the model, the rules or
    /// the tools are no longer the same, old reasoning would be rejected.
    pub(super) fn resume(
        &mut self,
        session: &AgentSession,
        system: String,
        now: &Beginning,
        keep_images: bool,
    ) -> Vec<ChatMessage> {
        let mut messages = std::mem::take(&mut self.messages);
        if self.rules != now.rules {
            messages[0] = ChatMessage::text("system", system);
        }
        let mut same = self.rules == now.rules && self.tools == now.tools;
        if self.model_path != session.model_path {
            same = false;
            renumber_calls(&mut messages);
        }
        for message in &mut messages {
            let gone = |path: &String| !keep_images || !Path::new(path).is_file();
            if message.image_paths.iter().any(gone) {
                message.image_paths.clear();
                same = false;
            }
        }
        if !same {
            context::drop_reasoning(&mut messages);
        }
        messages
    }
}

/// Providers write the identifiers of the calls in their own way, and some reject any other: nine
/// letters or digits suit them all.
fn renumber_calls(messages: &mut [ChatMessage]) {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut rename = |id: &mut String| {
        let next = format!("call{:05}", names.len());
        *id = names.entry(id.clone()).or_insert(next).clone();
    };
    for message in messages {
        for call in message.tool_calls.iter_mut().flatten() {
            rename(&mut call.id);
        }
        if let Some(id) = &mut message.tool_call_id {
            rename(id);
        }
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Keeps the conversation for the next turn.
    pub(super) fn keep_conversation(&mut self, session: &AgentSession) {
        forget_conversation(&session.id);
        let Some(last) = session.messages.last().filter(|_| !self.strict_isolation) else {
            return;
        };
        let mut messages = std::mem::take(&mut self.llm_messages);
        // What was being written when the turn was stopped.
        let answered = messages.last().is_some_and(|m| m.role == "assistant");
        if !answered && !last.content.trim().is_empty() && last.tool_calls.is_empty() {
            messages.push(ChatMessage::text("assistant", last.content.clone()));
        }
        if !is_complete(&messages) {
            return;
        }
        let mut kept = kept();
        kept.push_back(Conversation {
            session_id: session.id.clone(),
            model_path: session.model_path.clone(),
            last_message: last.id.clone(),
            count: session.messages.len(),
            undone: undone_calls(session),
            rules: std::mem::take(&mut self.beginning.rules),
            tools: std::mem::take(&mut self.beginning.tools),
            visible_tools: self.tool_catalog.visible_names(),
            digest: self.digest.take(),
            turn_state_said: std::mem::take(&mut self.turn_state_said),
            messages,
        });
        let size = |c: &Conversation| chat_prompt_tokens(&c.messages, 0) * 26 / 10;
        while kept.len() > MAX_CONVERSATIONS
            || (kept.len() > 1 && kept.iter().map(size).sum::<usize>() > MAX_BYTES)
        {
            kept.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::{ToolCall, ToolCallFunction};

    fn call(id: &str) -> ChatMessage {
        let mut message = ChatMessage::text("assistant", "");
        message.tool_calls = Some(vec![ToolCall {
            id: id.into(),
            call_type: "function".into(),
            function: ToolCallFunction {
                name: "read_file".into(),
                arguments: "{}".into(),
            },
        }]);
        message
    }

    fn result(id: &str) -> ChatMessage {
        let mut message = ChatMessage::text("tool", "text");
        message.tool_call_id = Some(id.into());
        message
    }

    #[test]
    fn calls_get_identifiers_that_every_provider_takes() {
        let mut messages = vec![
            call("toolu_01A"),
            result("toolu_01A"),
            call("x"),
            result("x"),
        ];
        assert!(is_complete(&messages));
        assert!(!is_complete(&messages[..3]));
        renumber_calls(&mut messages);
        assert!(is_complete(&messages));
        let ids: Vec<_> = messages
            .iter()
            .filter_map(|m| m.tool_call_id.as_deref())
            .collect();
        assert_eq!(ids, ["call00000", "call00001"]);
    }
}
