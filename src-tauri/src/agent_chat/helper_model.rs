//! The model for the side work of a turn: what its subagents think with and what reviews its
//! commands. It is the session's own model unless another was chosen for it, such as a local
//! one that works for free next to a model in the cloud.

use super::*;
use crate::inference::cloud::{is_cloud_model, is_local_api_model};
use crate::inference::llama_cpp::RuntimeLease;

/// What it takes to have that model ready. A local one starts when something needs it.
pub(super) struct Helpers<'a> {
    pub(super) llama: &'a LlamaCppManager,
    pub(super) binary_path: &'a str,
    /// The session's model, and where it runs when it is a local one.
    pub(super) model_path: &'a str,
    pub(super) port: Option<u16>,
    pub(super) chosen: Option<&'a str>,
}

pub(super) struct HelperModel<'a> {
    llama: &'a LlamaCppManager,
    path: String,
    port: Option<u16>,
    /// Tokens that fit in it, 0 when that is not known.
    pub(super) capacity: u32,
    /// How many subagents it serves at once.
    pub(super) parallelism: usize,
    /// Keeps a local model from being replaced while it works.
    _runtime: Option<RuntimeLease<'a>>,
}

impl<'a> Helpers<'a> {
    pub(super) fn of(
        session: &'a AgentSession,
        llama: &'a LlamaCppManager,
        binary_path: &'a str,
        port: Option<u16>,
    ) -> Self {
        Self {
            llama,
            binary_path,
            model_path: &session.model_path,
            port,
            chosen: session.helper_model.as_deref(),
        }
    }

    /// The same, with another model chosen if one is given.
    pub(super) fn with<'b>(&'b self, chosen: Option<&'b str>) -> Helpers<'b> {
        Helpers {
            llama: self.llama,
            binary_path: self.binary_path,
            model_path: self.model_path,
            port: self.port,
            chosen: chosen.or(self.chosen),
        }
    }

    /// The other model, when there is one that can work next to the session's.
    fn other(&self) -> Option<&'a str> {
        let chosen = self
            .chosen
            .filter(|path| !path.trim().is_empty() && *path != self.model_path)?;
        // Only one local model is loaded at a time, and the session has it.
        (self.port.is_none() || is_cloud_model(chosen)).then_some(chosen)
    }

    pub(super) async fn open(
        &self,
        state: &AgentTurnState,
        cancel: &Arc<AtomicBool>,
    ) -> Result<HelperModel<'a>, String> {
        let Some(path) = self.other() else {
            return Ok(HelperModel {
                llama: self.llama,
                path: self.model_path.to_owned(),
                port: self.port,
                capacity: state.context_capacity.load(Ordering::Relaxed),
                parallelism: state.subagent_parallelism.load(Ordering::Acquire),
                _runtime: None,
            });
        };
        let (cloud, local_api) = (is_cloud_model(path), is_local_api_model(path));
        let (capacity, _, profile, runtime) = resolve_turn_runtime(
            self.llama,
            self.binary_path.to_owned(),
            path,
            None,
            local_api,
            cloud,
            cancel,
        )
        .await
        .map_err(|error| {
            format!("The model chosen for subagents and reviews could not be used: {error}")
        })?;
        let port = runtime.as_ref().map(|lease| lease.port);
        let hosted = cloud && !local_api;
        Ok(HelperModel {
            llama: self.llama,
            path: path.to_owned(),
            port,
            capacity,
            parallelism: subagent_parallelism(profile.agent_parallelism, hosted, port, self.llama)
                .await,
            _runtime: runtime,
        })
    }
}

impl HelperModel<'_> {
    pub(super) fn is_local(&self) -> bool {
        self.port.is_some()
    }

    pub(super) async fn ask(
        &self,
        request: ChatRequest,
        cancel: &Arc<AtomicBool>,
    ) -> Result<crate::inference::ChatResponse, String> {
        match self.port {
            Some(port) => self
                .llama
                .chat_stream(port, request, Some(cancel), |_, _| {})
                .await
                .map_err(|error| error.to_string()),
            None => crate::inference::cloud::chat_stream_cloud(
                &self.path,
                request,
                Some(cancel),
                |_, _| {},
            )
            .await
            .map_err(|error| error.to_string()),
        }
    }

    /// Tokens of a request as a local model counts them.
    pub(super) async fn count(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
        reasoning: Option<&str>,
        cancel: &Arc<AtomicBool>,
    ) -> Option<usize> {
        let counted = self
            .llama
            .count_chat_prompt(self.port?, messages, tools, reasoning, Some(cancel))
            .await;
        counted.ok().flatten().map(|tokens| tokens as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_local_models_never_work_at_once() {
        let llama = LlamaCppManager::new();
        let other = |port, chosen| {
            let helpers = Helpers {
                llama: &llama,
                binary_path: "",
                model_path: "main",
                port,
                chosen,
            };
            helpers.other()
        };
        assert_eq!(other(None, Some("small.gguf")), Some("small.gguf"));
        assert_eq!(other(Some(8080), Some("small.gguf")), None);
        let cloud = "cloud::openai::gpt-5.1-mini";
        assert!(is_cloud_model(cloud));
        let cloud = Some(cloud);
        assert_eq!(other(Some(8080), cloud), cloud);
        assert_eq!(other(None, cloud), cloud);
        for none in [None, Some(""), Some("main")] {
            assert_eq!(other(None, none), None);
        }
    }
}
