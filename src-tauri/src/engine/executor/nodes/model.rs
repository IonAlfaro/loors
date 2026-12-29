//! The model wired to a node: what it is, how to load it and how to ask it something.

use super::*;
use crate::inference::cloud::{chat_stream_cloud, is_cloud_model, parse_cloud_model};
use crate::inference::llama_cpp::RuntimeLease;
use crate::inference::{ChatResponse, ModelLoadConfig, ModelTuningProfile};

/// Context assumed for a cloud model whose node does not say one.
const CLOUD_CONTEXT_SIZE: u32 = 128_000;

/// How a cancelled model call reports itself.
pub(super) const MODEL_CANCELLED: &str = "__CANCELLED__";

/// How a step that needs a decision ends when its model gave none: cancelled if the run was
/// stopped, also while the model was loading.
pub(super) fn no_decision(err: &str, step: &str) -> NodeStepOutcome {
    if err == MODEL_CANCELLED {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            format!("Run stopped during {step}."),
        );
    }
    judge_unavailable(err)
}

pub(super) enum MissingModel {
    NotConnected,
    NoRuntime,
    NoFile(String),
}

impl MissingModel {
    /// The short form, for a step that decides (`who`) and cannot.
    pub(super) fn reason(&self, who: &str) -> String {
        match self {
            Self::NotConnected => format!("connect a model to the {who}"),
            Self::NoRuntime | Self::NoFile(_) => "model or runtime not found".to_string(),
        }
    }

    pub(super) fn explain(&self) -> String {
        match self {
            Self::NotConnected => {
                "No model is connected: connect a Model node to the 'model' port.".to_string()
            }
            Self::NoRuntime => {
                "The llama.cpp runtime is not installed: open 'Runtime' to download it.".to_string()
            }
            Self::NoFile(path) => format!(
                "GGUF model not found at '{path}'. Select a valid GGUF model in the Model node (or scan your local models)."
            ),
        }
    }
}

pub(super) struct ConnectedModel<'a> {
    node: &'a GraphNode,
    pub(super) path: String,
    pub(super) profile: ModelTuningProfile,
    pub(super) context_size: u32,
    pub(super) sees_images: bool,
    pub(super) runtime_version: String,
    /// How to load it; `None` for a cloud model.
    load: Option<ModelLoadConfig>,
}

impl<'a> ConnectedModel<'a> {
    pub(super) fn find(
        node: &GraphNode,
        graph: &WorkflowGraph,
        node_map: &HashMap<String, &'a GraphNode>,
        backend: &RuntimeBackendKind,
    ) -> Result<Self, MissingModel> {
        let model_node = find_connected_model_node(graph, node_map, &node.id)
            .ok_or(MissingModel::NotConnected)?;
        let path = config_str(model_node, "modelPath", "");
        let context_size = config_u64(model_node, "contextSize", 0) as u32;
        if is_cloud_model(&path) {
            return Ok(Self {
                node: model_node,
                path,
                profile: ModelTuningProfile::default(),
                context_size: if context_size > 0 {
                    context_size
                } else {
                    CLOUD_CONTEXT_SIZE
                },
                sees_images: true,
                runtime_version: "Cloud API".to_string(),
                load: None,
            });
        }
        if !Path::new(&path).exists() {
            return Err(MissingModel::NoFile(path));
        }
        let runtime = find_installed_binary(backend.clone()).ok_or(MissingModel::NoRuntime)?;
        let (load, profile) = resolve_load_config_with_profile(
            runtime.binary_path,
            &path,
            (context_size > 0).then_some(context_size),
            opt_config_str(model_node, "mmprojPath"),
        );
        Ok(Self {
            node: model_node,
            path,
            profile,
            context_size: load.context_size,
            sees_images: load.mmproj_path.is_some(),
            runtime_version: runtime.version,
            load: Some(load),
        })
    }

    pub(super) fn is_cloud(&self) -> bool {
        self.load.is_none()
    }

    pub(super) fn short_name(&self) -> String {
        if self.is_cloud() {
            return parse_cloud_model(&self.path)
                .map(|(provider, model)| format!("{provider}/{model}"))
                .unwrap_or_else(|| self.path.clone());
        }
        Path::new(&self.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&self.path)
            .to_string()
    }

    /// The output limit set in the Model node, or in the profile of a local model.
    pub(super) fn max_tokens(&self) -> Option<u32> {
        let in_node = config_u64(self.node, "maxTokens", 0) as u32;
        let limit = if in_node == 0 && !self.is_cloud() {
            self.profile.max_tokens
        } else {
            in_node
        };
        (limit > 0).then_some(limit)
    }

    /// A request with the sampling of the Model node and no output limit.
    pub(super) fn request(&self, node: &GraphNode, messages: Vec<ChatMessage>) -> ChatRequest {
        let profile = &self.profile;
        ChatRequest {
            messages,
            tools: Vec::new(),
            temperature: config_f32(self.node, "temperature", profile.temperature),
            top_p: Some(config_f32(self.node, "topP", profile.top_p)),
            max_tokens: None,
            min_p: Some(profile.min_p),
            repeat_penalty: Some(profile.repeat_penalty),
            seed: Some(profile.seed),
            reasoning_effort: node_reasoning_effort(node),
        }
    }

    /// A request for a decision: nearly deterministic and with little reasoning unless the node
    /// asks for more.
    pub(super) fn decision_request(
        &self,
        node: &GraphNode,
        messages: Vec<ChatMessage>,
    ) -> ChatRequest {
        ChatRequest {
            temperature: 0.1,
            top_p: Some(self.profile.top_p),
            reasoning_effort: opt_config_str(node, "reasoningEffort")
                .or_else(|| Some("low".to_string())),
            ..self.request(node, messages)
        }
    }

    /// Loads a local model and keeps it in use while the lease lives. Cloud models need none.
    pub(super) async fn lease<'l>(
        &self,
        llama: &'l LlamaCppManager,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<RuntimeLease<'l>>, String> {
        match &self.load {
            Some(load) => llama
                .lease_for_request(load.clone(), Some(cancel))
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    /// Sends a request to the leased local server, or to the cloud when there is no `port`.
    pub(super) async fn ask(
        &self,
        llama: &LlamaCppManager,
        port: Option<u16>,
        request: ChatRequest,
        cancel: &Arc<AtomicBool>,
        on_token: impl FnMut(bool, &str),
    ) -> Result<ChatResponse, String> {
        match port {
            Some(port) => {
                llama
                    .chat_stream(port, request, Some(cancel), on_token)
                    .await
            }
            None => chat_stream_cloud(&self.path, request, Some(cancel), on_token).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_stopped_while_the_model_loads_is_cancelled_not_failed() {
        let ends = |err: &str| match no_decision(err, "LLM Judge") {
            NodeStepOutcome::Finish(outcome, summary) => (outcome, summary),
            _ => panic!("it must end the run"),
        };
        let (outcome, summary) = ends(MODEL_CANCELLED);
        assert!(matches!(outcome, RunOutcomeKind::Cancelled));
        assert_eq!(summary, "Run stopped during LLM Judge.");
        let (outcome, summary) = ends("no memory left");
        assert!(matches!(outcome, RunOutcomeKind::Failed));
        assert!(summary.contains("no memory left"));
    }
}
