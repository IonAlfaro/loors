use super::*;

/// Runs the tool-less closing turn that makes an agent which spent all its
/// steps calling tools still produce a written summary for downstream nodes.
pub(super) async fn final_synthesis(
    request: ChatRequest,
    port: Option<u16>,
    model_path: &str,
    llama: &LlamaCppManager,
    cancel: &Arc<AtomicBool>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> Result<String, NodeStepOutcome> {
    let iter = ctx.iteration;
    reserve_llm_call(ctx)?;
    let synth_res = if let Some(p) = port {
        llama.chat_stream(p, request, Some(cancel), |_, _| {}).await
    } else {
        crate::inference::cloud::chat_stream_cloud(model_path, request, Some(cancel), |_, _| {})
            .await
    };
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
        Err(err) if err == "__CANCELLED__" => Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Final synthesis cancelled.".into(),
        )),
        Err(err) => Err(NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)),
    }
}
