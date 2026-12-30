//! The `shell` node: runs a command and keeps its output and exit code.

use super::*;
use crate::engine::command_template::Dialect;

pub(in crate::engine::executor) async fn run_shell_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let timeout_sec = config_u64(node, "timeoutSec", 120);
    let docker_image = config_str(node, "dockerImage", "");
    let command_str = match ctx.render_command(
        &config_str(node, "command", ""),
        Dialect::of(&docker_image),
        |_| None,
    ) {
        Ok(command) => command,
        Err(message) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, message),
    };

    if command_str.trim().is_empty() {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "The Shell node has no command configured.".to_string(),
        );
    }

    let iter = ctx.iteration;
    let node_ws = effective_workspace(graph, node_map, node, ctx);
    let (effective_cmd, mut container) =
        sandboxed_command(&command_str, &docker_image, &node_ws, false);

    log(
        iter,
        LogStreamKind::System,
        if !docker_image.trim().is_empty() {
            format!("Docker Sandbox ({}) $ {}", docker_image.trim(), command_str)
        } else {
            format!("Running in '{}': $ {}", node_ws, command_str)
        },
    );

    match run_shell_command(
        &effective_cmd,
        &node_ws,
        timeout_sec,
        cancel,
        |stream, line| log(iter, stream, line),
    )
    .await
    {
        Ok((exit_code, stdout, stderr)) => {
            container.finished();
            ctx.last.exit_code = Some(exit_code);
            ctx.last.stdout = stdout;
            ctx.last.stderr = stderr;
            log(
                iter,
                LogStreamKind::System,
                format!("Command finished with exit_code = {exit_code}"),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }
        Err(ShellRunError::Cancelled) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Command stopped by the user.".to_string(),
        ),
        Err(ShellRunError::Failed(msg)) => {
            ctx.last.exit_code = Some(-1);
            ctx.last.stderr = msg.clone();
            log(iter, LogStreamKind::Stderr, msg.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg)
        }
    }
}
