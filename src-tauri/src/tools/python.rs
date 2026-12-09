//! `python_exec`: lets an agent of a workflow run Python in the run's kernel sessions
//! (`engine::kernel`), so what it computes stays available to its next call and to the Python
//! Kernel nodes that use the same session name.
//!
//! The code always runs in a throwaway Docker container with the workspace mounted, no network
//! and memory and CPU limits; the agent cannot choose to run on the machine. Packages are
//! installed once, with network, into the workspace and then used offline. Like the research
//! tools, it only works inside a workflow run, which owns the sessions.
use super::ToolResult;
use crate::engine::kernel::{self, KernelError, Launch};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_IMAGE: &str = "python:3.12-slim";

pub fn definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "python_exec",
            "description": "Run Python code in a persistent session: variables, imports and loaded data stay available to your next python_exec call (same `session`). Use it for calculations, simulations and data analysis instead of writing a script file each time. Runs in an isolated container with the project at /workspace and no network. What the code prints is returned; an exception returns its traceback and the session keeps its variables. Write results you want to keep to files in the project.",
            "parameters": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Python code to run" },
                    "session": { "type": "string", "description": "Session name (default 'agent'); calls with the same name share variables" },
                    "packages": { "type": "array", "items": { "type": "string" }, "description": "Packages the session needs, e.g. [\"numpy\", \"pandas>=2\"]. Installed once, then reused." },
                    "reset": { "type": "boolean", "description": "Forget the session's variables before running" },
                    "timeout_sec": { "type": "integer", "description": "Time limit for this call (default 120, at most 600). Exceeding it ends the session and loses its variables." }
                },
                "required": ["code"]
            }
        }
    })
}

pub async fn run(workspace: &str, args: &Value) -> ToolResult {
    let Some(sessions) = kernel::current() else {
        return ToolResult::failed("python_exec only works inside a workflow run.");
    };
    let code = args.get("code").and_then(Value::as_str).unwrap_or_default();
    if code.trim().is_empty() {
        return ToolResult::failed("Missing required parameter 'code'.");
    }
    let session = args
        .get("session")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent");
    let packages: Vec<String> = args
        .get("packages")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(|p| p.trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    let timeout = Duration::from_secs(
        args.get("timeout_sec")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(1, 600),
    );
    let launch = Launch {
        workspace: workspace.to_string(),
        docker_image: DEFAULT_IMAGE.to_string(),
        memory: "1g".to_string(),
        cpus: "2".to_string(),
        packages,
        ..Launch::default()
    };
    let reset = args.get("reset").and_then(Value::as_bool).unwrap_or(false);
    let never = Arc::new(AtomicBool::new(false));
    match sessions
        .exec(session, &launch, code, timeout, reset, &never)
        .await
    {
        Ok(reply) => {
            let body = json!({
                "stdout": reply.stdout,
                "stderr": reply.stderr,
                "error": reply.error,
            })
            .to_string();
            if reply.error.is_some() {
                ToolResult::failed(body)
            } else {
                ToolResult::success(body)
            }
        }
        Err(KernelError::TimedOut) => ToolResult::failed(format!(
            "The code ran longer than {}s. The session was stopped and its variables are gone.",
            timeout.as_secs()
        )),
        Err(KernelError::Failed(why)) => ToolResult::failed(why),
        Err(KernelError::Cancelled) => ToolResult::failed("Stopped."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_refuses_to_run_outside_a_harness_run() {
        let result = run(".", &json!({ "code": "print(1)" })).await;
        assert!(format!("{result:?}").contains("only works inside a workflow run"));
    }

    #[test]
    fn the_definition_requires_code_and_offers_no_way_off_the_container() {
        let def = definition();
        let params = &def["function"]["parameters"];
        assert_eq!(params["required"], json!(["code"]));
        for forbidden in ["host", "allow_host", "network", "image", "docker_image"] {
            assert!(params["properties"].get(forbidden).is_none(), "{forbidden}");
        }
    }
}
