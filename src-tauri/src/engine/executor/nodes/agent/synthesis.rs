//! The last answer of an agent that ran out of steps.

use crate::engine::executor::nodes::model::ConnectedModel;
use crate::engine::executor::run_state::{reserve_llm_call, AGENT_SYNTHESIS_TRUNCATED};
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, LogStreamKind, RunOutcomeKind};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{ChatRequest, ModelError};
use crate::text::truncate;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Runs the tool-less closing turn that makes an agent which spent all its
/// steps calling tools still produce a written summary for downstream nodes.
pub(super) async fn final_synthesis(
    request: ChatRequest,
    port: Option<u16>,
    model: &ConnectedModel<'_>,
    llama: &LlamaCppManager,
    cancel: &Arc<AtomicBool>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> Result<String, NodeStepOutcome> {
    let iter = ctx.iteration;
    reserve_llm_call(ctx)?;
    let synth_res = model.ask(llama, port, request, cancel, |_, _| {}).await;
    match synth_res {
        Ok(resp) if resp.finish_reason.as_deref() == Some("length") => Err(
            NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, AGENT_SYNTHESIS_TRUNCATED.into()),
        ),
        Ok(resp)
            if !resp.content.trim().is_empty()
                && resp.tool_calls.is_empty()
                && !matches!(
                    resp.finish_reason.as_deref(),
                    Some("tool_calls" | "function_call")
                ) =>
        {
            log(iter, LogStreamKind::Agent, truncate(&resp.content, 800));
            Ok(resp.content)
        }
        Ok(_) => Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Final synthesis is invalid or empty.".into(),
        )),
        Err(ModelError::Cancelled) => Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Final synthesis cancelled.".into(),
        )),
        Err(err) => Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            err.to_string(),
        )),
    }
}
