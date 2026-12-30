//! The `custom` node: a user-defined command, web request or prompt.

use super::model::ConnectedModel;
use crate::engine::command_template::Dialect;
use crate::engine::executor::helpers::{node_field, render_authored, render_with_node_fields};
use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::run_state::reserve_llm_call;
use crate::engine::executor::shell::{run_shell_command, ShellRunError};
use crate::engine::executor::{integrations, NodeCall, NodeStepOutcome};
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use crate::inference::ChatMessage;
use crate::inference::ModelError;
use crate::text::truncate;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(in crate::engine::executor) async fn run_custom_node(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall {
        node,
        graph,
        node_map,
        cancel,
        ..
    } = call;
    match node.text("runner", "shell").as_str() {
        "prompt" => run_prompt(call, ctx, log).await,
        "http" => run_http(node, ctx, log).await,
        _ => run_command(node, graph, node_map, ctx, cancel, log).await,
    }
}

/// Leaves by `error` with the reason as the step's output, so an earlier one does not pass for it.
fn take_error_port(ctx: &mut ExecutionContext, why: String) -> NodeStepOutcome {
    ctx.last.stderr = why.clone();
    ctx.last.custom_output = why;
    NodeStepOutcome::Continue("error".to_string())
}

async fn run_prompt(
    call: NodeCall<'_>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let NodeCall {
        node,
        graph,
        node_map,
        backend,
        llama,
        cancel,
        ..
    } = call;
    let iter = ctx.iteration;
    let template = node.text("promptTemplate", "{{current_prompt}}");
    let prompt = render_with_node_fields(&template, ctx, node);
    let model = match ConnectedModel::find(node, graph, node_map, backend) {
        Ok(model) => model,
        Err(missing) => {
            let msg = format!("The prompt was not sent. {}", missing.explain());
            log(iter, LogStreamKind::Stderr, msg.clone());
            return take_error_port(ctx, msg);
        }
    };
    let schema = node
        .optional("outputSchema")
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| serde_json::from_str::<Value>(&raw))
        .transpose();
    let schema = match schema {
        Ok(schema) => schema,
        Err(err) => {
            let msg = format!("outputSchema is not valid JSON: {err}");
            log(iter, LogStreamKind::Stderr, msg.clone());
            return take_error_port(ctx, msg);
        }
    };
    let answer = match model.lease(llama, cancel).await {
        Ok(lease) => {
            let port = lease.as_ref().map(|lease| lease.port);
            ask_until_valid(call, &model, port, prompt, schema, ctx, log).await
        }
        Err(err) => Err(PromptFailure::Model(err)),
    };
    match answer {
        Ok(text) => {
            ctx.last.custom_output = text.clone();
            ctx.last.agent_output = text.clone();
            log(iter, LogStreamKind::Agent, text);
            NodeStepOutcome::Continue("ok".to_string())
        }
        Err(PromptFailure::Stop(outcome)) => outcome,
        Err(PromptFailure::Model(ModelError::Cancelled)) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Custom Prompt stopped by the user.".to_string(),
        ),
        Err(PromptFailure::Model(err)) => {
            let err = err.to_string();
            log(iter, LogStreamKind::Stderr, err.clone());
            take_error_port(ctx, err)
        }
    }
}

enum PromptFailure {
    /// The run ends here.
    Stop(NodeStepOutcome),
    /// The model gave no usable answer.
    Model(ModelError),
}

/// The model's answer; with a schema, the JSON value in it, sent back to be repaired until it
/// satisfies the schema or the attempts run out.
async fn ask_until_valid(
    call: NodeCall<'_>,
    model: &ConnectedModel<'_>,
    port: Option<u16>,
    prompt: String,
    schema: Option<Value>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> Result<String, PromptFailure> {
    let NodeCall {
        node,
        llama,
        cancel,
        ..
    } = call;
    let max_repairs = node.number("schemaRepairAttempts", 2).min(5) as usize;
    let first = match &schema {
        Some(schema) => format!(
            "{prompt}\n\nAnswer with only a JSON value that satisfies this JSON Schema, with no text around it:\n{schema}"
        ),
        None => prompt,
    };
    let mut conversation = vec![ChatMessage::text("user", first)];
    let mut repairs = 0usize;
    loop {
        reserve_llm_call(ctx).map_err(PromptFailure::Stop)?;
        let request = model.request(node, conversation.clone());
        let answer = model
            .ask(llama, port, request, cancel, |_, _| {})
            .await
            .map_err(PromptFailure::Model)?
            .content;
        let Some(schema) = &schema else {
            return Ok(answer);
        };
        let problems = match crate::schema_check::extract_json(&answer) {
            None => vec!["the answer is not valid JSON".to_string()],
            Some(value) => {
                let problems = crate::schema_check::validate(schema, &value);
                if problems.is_empty() {
                    return Ok(value.to_string());
                }
                problems
            }
        };
        if repairs >= max_repairs {
            return Err(PromptFailure::Model(
                format!(
                    "Structured output still invalid after {repairs} repair attempt(s): {}",
                    problems.join("; ")
                )
                .into(),
            ));
        }
        repairs += 1;
        log(
            ctx.iteration,
            LogStreamKind::System,
            format!(
                "Structured output invalid ({}); asking the model to repair it ({repairs}/{max_repairs}).",
                problems.join("; ")
            ),
        );
        conversation.push(ChatMessage::text("assistant", answer));
        conversation.push(ChatMessage::text(
            "user",
            format!(
                "That answer does not satisfy the JSON Schema:\n- {}\nReturn only the corrected JSON value.",
                problems.join("\n- ")
            ),
        ));
    }
}

async fn run_http(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let method = node.text("httpMethod", "POST").to_uppercase();
    let authored = |template: &str| render_authored(ctx, template, |name| node_field(node, name));
    let url = authored(&node.text("httpUrl", ""));
    let headers_raw = authored(&node.text("httpHeaders", "{}"));
    let body = render_with_node_fields(&node.text("httpBody", ""), ctx, node);
    log(
        iter,
        LogStreamKind::System,
        format!(
            "Custom HTTP {method} {}",
            render_with_node_fields(&node.text("httpUrl", ""), ctx, node)
        ),
    );

    let req_method =
        reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
    let body = (!body.trim().is_empty() && method != "GET" && method != "HEAD").then_some(body);
    match integrations::send_guarded(node, &url, req_method, &headers_raw, None, body).await {
        Ok((status, ok, text)) => {
            ctx.last.http.status = Some(status);
            ctx.last.http.response = text.clone();
            ctx.last.custom_output = text.clone();
            log(
                iter,
                LogStreamKind::Stdout,
                format!("HTTP {status}: {}", truncate(&text, 220)),
            );
            NodeStepOutcome::Continue(if ok { "ok" } else { "error" }.to_string())
        }
        Err(message) => {
            ctx.last.http.status = None;
            ctx.last.http.response = message.clone();
            log(iter, LogStreamKind::Stderr, message.clone());
            take_error_port(ctx, message)
        }
    }
}

async fn run_command(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let branch_on_exit = node.flag("branchOnExit", true);
    let cmd_tpl = with_node_fields(&node.text("commandTemplate", ""), node, ctx);
    let rendered = ctx.render_command(&cmd_tpl, Dialect::of(""), |_| None);
    let cmd_str = match rendered {
        Ok(command) => command,
        Err(message) => {
            log(iter, LogStreamKind::Stderr, message.clone());
            return take_error_port(ctx, message);
        }
    };
    if cmd_str.trim().is_empty() {
        let message = "Custom node has no command.".to_string();
        log(iter, LogStreamKind::Stderr, message.clone());
        return take_error_port(ctx, message);
    }
    let node_ws = effective_workspace(graph, node_map, node, ctx);
    log(
        iter,
        LogStreamKind::System,
        format!("Custom CLI in '{node_ws}': $ {cmd_str}"),
    );
    match run_shell_command(&cmd_str, &node_ws, 120, cancel, |s, line| {
        log(iter, s, line);
    })
    .await
    {
        Ok((code, stdout, stderr)) => {
            ctx.last.exit_code = Some(code);
            ctx.last.stdout = stdout.clone();
            ctx.last.stderr = stderr;
            ctx.last.custom_output = stdout;
            if branch_on_exit {
                NodeStepOutcome::Continue(if code == 0 { "ok" } else { "error" }.to_string())
            } else {
                NodeStepOutcome::Continue("ok".to_string())
            }
        }
        Err(ShellRunError::Cancelled) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Custom Node stopped by the user.".to_string(),
        ),
        Err(ShellRunError::Failed(msg)) => {
            log(iter, LogStreamKind::Stderr, msg.clone());
            ctx.last.exit_code = Some(-1);
            ctx.last.stdout.clear();
            take_error_port(ctx, msg)
        }
    }
}

/// The node's own settings, written in where its command names them: the author's text, like the
/// rest of the command, so `{{flags}}` = `-i --hidden` stays two arguments. A run value named in
/// a setting is still left to `render_command`, which never runs it.
fn with_node_fields(template: &str, node: &GraphNode, ctx: &ExecutionContext) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match node_field(node, name).filter(|_| ctx.lookup(name).is_none()) {
            Some(text) => out.push_str(&text),
            None => {
                out.push_str("{{");
                out.push_str(name);
                out.push_str("}}");
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod field_tests {
    use super::*;
    use crate::engine::types::LastOutputs;

    #[test]
    fn a_setting_is_the_authors_text_and_a_run_value_in_it_stays_a_value() {
        let node: GraphNode = serde_json::from_value(serde_json::json!({
            "id": "n", "data": {"kind": "custom", "title": "Search", "config": {
                "flags": "-i --hidden", "pattern": "{{agent_output}}"
            }}
        }))
        .unwrap();
        let ctx = ExecutionContext {
            last: LastOutputs {
                agent_output: "x; touch pwned".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let template = with_node_fields("rg {{flags}} {{pattern}}", &node, &ctx);
        assert_eq!(template, "rg -i --hidden {{agent_output}}");
        let command = ctx
            .render_command(&template, Dialect::Posix, |_| None)
            .unwrap();
        assert!(
            command.contains("rg -i --hidden \"${LOORS_V1}\""),
            "{command}"
        );
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use crate::engine::executor::run_state::{EventEmitter, OpenGates};
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers every request with `answer` and returns the address.
    async fn serve(answer: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 2048];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(&answer).await;
            }
        });
        address
    }

    async fn call(url: &str, allow_private: bool) -> (String, ExecutionContext) {
        let node: GraphNode = serde_json::from_value(serde_json::json!({
            "id": "c", "data": {"kind": "custom", "title": "Call", "config": {
                "runner": "http", "httpMethod": "GET", "httpUrl": url,
                "allowPrivateNetwork": allow_private,
            }}
        }))
        .unwrap();
        let graph = WorkflowGraph {
            name: "t".into(),
            nodes: vec![],
            edges: vec![],
        };
        let mut ctx = ExecutionContext::default();
        let emit: EventEmitter = Arc::new(|_| {});
        let call = NodeCall {
            run_id: "test",
            node: &node,
            graph: &graph,
            node_map: &HashMap::new(),
            backend: &RuntimeBackendKind::Cpu,
            llama: &LlamaCppManager::new(),
            open_gates: &OpenGates::default(),
            depth: 0,
            cancel: &Arc::new(AtomicBool::new(false)),
            emit: &emit,
        };
        let outcome = run_custom_node(call, &mut ctx, &|_, _, _| {}).await;
        match outcome {
            NodeStepOutcome::Continue(port) => (port, ctx),
            NodeStepOutcome::Finish(_, why) => panic!("{why}"),
        }
    }

    #[tokio::test]
    async fn a_private_address_needs_permission() {
        let url = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecret".to_vec()).await;
        let (port, ctx) = call(&url, false).await;
        assert_eq!(port, "error");
        assert!(
            ctx.last.http.response.contains("SSRF"),
            "{}",
            ctx.last.http.response
        );
        assert!(!ctx.last.custom_output.contains("secret"));
        let (port, ctx) = call(&url, true).await;
        assert_eq!(
            (port.as_str(), ctx.last.custom_output.as_str()),
            ("ok", "secret")
        );
    }

    #[tokio::test]
    async fn an_endless_answer_is_refused() {
        let size = 9 * 1024 * 1024;
        let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").into_bytes();
        answer.resize(answer.len() + size, b'a');
        let (port, ctx) = call(&serve(answer).await, true).await;
        assert_eq!(port, "error");
        assert!(
            ctx.last.http.response.contains("8 MiB"),
            "{}",
            ctx.last.http.response
        );
    }
}
