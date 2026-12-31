//! The `swarm` node: prepares a team of agents and hands over to `engine::swarm`.

use crate::engine::executor::graph_helpers::{
    find_connected_model_node, find_connected_nodes_by_handle, find_next_node,
};
use crate::engine::executor::node_config::{effective_workspace, node_reasoning_effort};
use crate::engine::executor::{NodeCall, NodeStepOutcome};
use crate::engine::swarm::{
    parse_swarm_config, SwarmConfig, SwarmError, SwarmModelDefaults, SwarmRequest,
};
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind};
use crate::skills::load_skill_file;
use std::path::Path;

pub(in crate::engine::executor) async fn run_swarm_node(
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
    let iter = ctx.iteration;
    let node_ws = effective_workspace(graph, node_map, node, ctx);
    let connected_model = find_connected_model_node(graph, node_map, &node.id);
    let default_model_path = connected_model
        .map(|m| m.text("modelPath", ""))
        .unwrap_or_default();

    let raw_objective = node.text("objectiveTemplate", "{{current_prompt}}");
    let rendered_objective = ctx.render_template(&raw_objective);
    let raw_coord_prompt = node.text("coordinatorPrompt",
                "You are the swarm coordinator. Break the goal down, assign clear tasks with @worker, review their deliveries and call swarm_finish with the final synthesis.",
            );
    let rendered_coord_prompt = ctx.render_template(&raw_coord_prompt);

    let mut swarm_cfg =
        parse_swarm_config(&node.data.config, rendered_objective, rendered_coord_prompt);
    for worker in &mut swarm_cfg.workers {
        if !worker.objective.trim().is_empty() {
            worker.objective = ctx.render_template(&worker.objective);
        }
        for file in &mut worker.required_files {
            *file = ctx.render_template(file).trim().to_string();
        }
        worker.required_files.retain(|f| !f.is_empty());
    }

    if default_model_path.trim().is_empty()
        && swarm_cfg
            .workers
            .iter()
            .all(|w| w.model_path.trim().is_empty())
    {
        let msg = "The Swarm node needs a 'local_model' node connected to the 'model_ref' port (or a model configured in its workers).".to_string();
        log(iter, LogStreamKind::Stderr, msg.clone());
        ctx.last.swarm.output = msg;
        if find_next_node(&graph.edges, &node.id, "error").is_some() {
            return NodeStepOutcome::Continue("error".to_string());
        }
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, ctx.last.swarm.output.clone());
    }

    let defaults = model_defaults(node, connected_model, &swarm_cfg);
    let extra_context = shared_context(call, ctx);
    log(
        iter,
        LogStreamKind::System,
        format!(
            "Swarm started: {} workers (maxRounds={}, maxConcurrency={}, worktrees={})...",
            swarm_cfg.workers.len(),
            swarm_cfg.max_rounds,
            swarm_cfg.max_concurrency,
            swarm_cfg.use_worktrees
        ),
    );

    match crate::engine::swarm::run_swarm_node(
        SwarmRequest {
            run_id,
            node_id: &node.id,
            node_title: &node.data.title,
            iteration: iter,
            workspace: &node_ws,
            cfg: swarm_cfg,
            defaults,
            extra_context: &extra_context,
        },
        backend.clone(),
        llama.clone(),
        cancel.clone(),
        emit.clone(),
    )
    .await
    {
        Ok(res) => {
            ctx.last.swarm.output = res.output.clone();
            ctx.last.swarm.board = res.board_transcript;
            ctx.last.agent_output = res.output.clone();
            ctx.node_outputs.insert(node.id.clone(), res.output.clone());
            ctx.node_outputs.insert(node.data.title.clone(), res.output);
            log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Swarm finished (converged={}). Result available in {{{{swarm_output}}}} and {{{{agent_output}}}}.",
                            res.converged
                        ),
                    );
            if res.converged {
                NodeStepOutcome::Continue("exec".to_string())
            } else if find_next_node(&graph.edges, &node.id, "error").is_some() {
                NodeStepOutcome::Continue("error".to_string())
            } else {
                NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, ctx.last.swarm.output.clone())
            }
        }
        Err(err @ SwarmError::BudgetExhausted) => {
            NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, err.to_string())
        }
        Err(SwarmError::Cancelled) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Run stopped immediately by the user.".to_string(),
        ),
        Err(err) => {
            let err = err.to_string();
            log(iter, LogStreamKind::Stderr, format!("Swarm error: {err}"));
            ctx.last.swarm.output = err.clone();
            if find_next_node(&graph.edges, &node.id, "error").is_some() {
                NodeStepOutcome::Continue("error".to_string())
            } else {
                NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
            }
        }
    }
}

/// The model of the workers that choose none: the connected one, or else that of the first worker
/// that has its own.
fn model_defaults(
    node: &GraphNode,
    connected_model: Option<&GraphNode>,
    cfg: &SwarmConfig,
) -> SwarmModelDefaults {
    let reasoning_effort = node_reasoning_effort(node);
    let Some(model) = connected_model else {
        let first = cfg.workers.iter().find(|w| !w.model_path.trim().is_empty());
        return SwarmModelDefaults {
            model_path: first.map(|w| w.model_path.clone()).unwrap_or_default(),
            context_size: None,
            mmproj_path: None,
            temperature: 0.35,
            top_p: Some(0.95),
            max_tokens: None,
            repeat_penalty: Some(1.05),
            reasoning_effort,
        };
    };
    let positive = |name: &str| Some(model.number(name, 0) as u32).filter(|n| *n > 0);
    SwarmModelDefaults {
        model_path: model.text("modelPath", ""),
        context_size: positive("contextSize"),
        mmproj_path: model.optional("mmprojPath"),
        temperature: model.decimal("temperature", 0.35),
        top_p: Some(model.decimal("topP", 0.95)),
        max_tokens: positive("maxTokens"),
        repeat_penalty: Some(1.05),
        reasoning_effort,
    }
}

/// What every worker is told: the connected skills, and the knowledge and memory read so far.
fn shared_context(call: NodeCall<'_>, ctx: &ExecutionContext) -> String {
    let NodeCall {
        node,
        graph,
        node_map,
        ..
    } = call;
    let mut extra_parts = Vec::new();
    let skill_nodes = find_connected_nodes_by_handle(graph, node_map, &node.id, "skill_ref");
    for sn in skill_nodes {
        let skill_path = sn.text("skillPath", "");
        let inline_body = sn.text("inlineInstructions", "");
        if !skill_path.trim().is_empty() && Path::new(&skill_path).exists() {
            if let Ok(sk) = load_skill_file(Path::new(&skill_path)) {
                extra_parts.push(format!("### Skill: {}\n{}", sk.name, sk.body));
            }
        } else if !inline_body.trim().is_empty() {
            extra_parts.push(format!("### Skill: {}\n{}", sn.data.title, inline_body));
        }
    }
    if !ctx.last.rag_context.trim().is_empty() {
        extra_parts.push(format!("### RAG context\n{}", ctx.last.rag_context));
    }
    if !ctx.last.memory.trim().is_empty() {
        extra_parts.push(format!("### Memory\n{}", ctx.last.memory));
    }
    extra_parts.join("\n\n")
}
