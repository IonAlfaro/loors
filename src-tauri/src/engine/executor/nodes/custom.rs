use super::*;
use crate::engine::command_template::Dialect;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine::executor) async fn run_custom_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let runner = config_str(node, "runner", "shell");
    let branch_on_exit = node
        .data
        .config
        .get("branchOnExit")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let iter = ctx.iteration;

    match runner.as_str() {
        "prompt" => {
            let tpl = config_str(node, "promptTemplate", "{{current_prompt}}");
            let rendered = render_with_node_fields(&tpl, ctx, node);
            let connected_model = find_connected_model_node(graph, node_map, &node.id);
            let installed_runtime = find_installed_binary(backend.clone());

            if let Some(model_node) = connected_model {
                let model_path = config_str(model_node, "modelPath", "");
                let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
                if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
                    let (port_res, model_profile) = if is_cloud {
                        (Ok(None), crate::inference::ModelTuningProfile::default())
                    } else {
                        let rt = installed_runtime
                            .expect("installed runtime is resolved before local inference");
                        let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
                        let (load_cfg, prof) = resolve_load_config_with_profile(
                            rt.binary_path,
                            &model_path,
                            if raw_ctx > 0 { Some(raw_ctx) } else { None },
                            opt_config_str(model_node, "mmprojPath"),
                        );
                        (
                            llama
                                .lease_for_request(load_cfg, Some(cancel))
                                .await
                                .map(Some),
                            prof,
                        )
                    };
                    let temperature =
                        config_f32(model_node, "temperature", model_profile.temperature);
                    match port_res {
                        Ok(port_opt) => {
                            let output_schema = match opt_config_str(node, "outputSchema")
                                .filter(|s| !s.trim().is_empty())
                            {
                                None => None,
                                Some(raw) => {
                                    match serde_json::from_str::<serde_json::Value>(&raw) {
                                        Ok(schema) => Some(schema),
                                        Err(err) => {
                                            log(
                                                iter,
                                                LogStreamKind::Stderr,
                                                format!("outputSchema is not valid JSON: {err}"),
                                            );
                                            return NodeStepOutcome::Continue("error".to_string());
                                        }
                                    }
                                }
                            };
                            let max_repairs =
                                config_u64(node, "schemaRepairAttempts", 2).min(5) as usize;
                            let first_prompt = match &output_schema {
                                        Some(schema) => format!(
                                            "{rendered}\n\nAnswer with only a JSON value that satisfies this JSON Schema, with no text around it:\n{schema}"
                                        ),
                                        None => rendered.clone(),
                                    };
                            let user_message = |text: String| ChatMessage {
                                role: "user".into(),
                                content: Some(text),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: Vec::new(),
                            };
                            let mut conversation = vec![user_message(first_prompt)];
                            let mut repairs = 0usize;
                            let custom_res = loop {
                                let req = ChatRequest {
                                    messages: conversation.clone(),
                                    tools: Vec::new(),
                                    temperature,
                                    top_p: Some(config_f32(
                                        model_node,
                                        "topP",
                                        model_profile.top_p,
                                    )),
                                    max_tokens: None,
                                    min_p: Some(model_profile.min_p),
                                    repeat_penalty: Some(model_profile.repeat_penalty),
                                    seed: Some(model_profile.seed),
                                    reasoning_effort: node_reasoning_effort(node),
                                };
                                if let Err(outcome) = reserve_llm_call(ctx) {
                                    return outcome;
                                }
                                let answer = if let Some(lease) = port_opt.as_ref() {
                                    llama
                                        .chat_stream(lease.port, req, Some(cancel), |_, _| {})
                                        .await
                                } else {
                                    crate::inference::cloud::chat_stream_cloud(
                                        &model_path,
                                        req,
                                        Some(cancel),
                                        |_, _| {},
                                    )
                                    .await
                                };
                                let Some(schema) = output_schema.as_ref() else {
                                    break answer;
                                };
                                let Ok(mut resp) = answer else { break answer };
                                let problems =
                                    match crate::schema_check::extract_json(&resp.content) {
                                        None => {
                                            vec!["the answer is not valid JSON".to_string()]
                                        }
                                        Some(value) => {
                                            let problems =
                                                crate::schema_check::validate(schema, &value);
                                            if problems.is_empty() {
                                                resp.content = value.to_string();
                                                break Ok(resp);
                                            }
                                            problems
                                        }
                                    };
                                if repairs >= max_repairs {
                                    log(
                                                iter,
                                                LogStreamKind::Stderr,
                                                format!("Structured output still invalid after {repairs} repair attempt(s): {}", problems.join("; ")),
                                            );
                                    return NodeStepOutcome::Continue("error".to_string());
                                }
                                repairs += 1;
                                log(
                                            iter,
                                            LogStreamKind::System,
                                            format!("Structured output invalid ({}); asking the model to repair it ({repairs}/{max_repairs}).", problems.join("; ")),
                                        );
                                conversation.push(ChatMessage {
                                    role: "assistant".into(),
                                    content: Some(resp.content),
                                    tool_calls: None,
                                    tool_call_id: None,
                                    image_paths: Vec::new(),
                                });
                                conversation.push(user_message(format!(
                                            "That answer does not satisfy the JSON Schema:\n- {}\nReturn only the corrected JSON value.",
                                            problems.join("\n- ")
                                        )));
                            };
                            match custom_res {
                                Ok(resp) => {
                                    ctx.last_custom_output = resp.content.clone();
                                    ctx.last_agent_output = resp.content.clone();
                                    log(iter, LogStreamKind::Agent, resp.content);
                                    return NodeStepOutcome::Continue("ok".to_string());
                                }
                                Err(err) if err == "__CANCELLED__" => {
                                    return NodeStepOutcome::Finish(
                                        RunOutcomeKind::Cancelled,
                                        "Custom Prompt stopped by the user.".to_string(),
                                    );
                                }
                                Err(err) => {
                                    log(iter, LogStreamKind::Stderr, err);
                                    return NodeStepOutcome::Continue("error".to_string());
                                }
                            }
                        }
                        Err(err) => {
                            log(iter, LogStreamKind::Stderr, err);
                            return NodeStepOutcome::Continue("error".to_string());
                        }
                    }
                }
                let msg = format!(
                    "The prompt was not sent: the model '{model_path}' or the llama.cpp runtime is missing."
                );
                log(iter, LogStreamKind::Stderr, msg);
                return NodeStepOutcome::Continue("error".to_string());
            }
            log(
                iter,
                LogStreamKind::Agent,
                format!("[Custom Prompt Mock] {}", truncate(&rendered, 240)),
            );
            ctx.last_custom_output = rendered;
            NodeStepOutcome::Continue("ok".to_string())
        }

        "http" => {
            let method = config_str(node, "httpMethod", "POST").to_uppercase();
            let authored =
                |template: &str| render_authored(ctx, template, |name| node_field(node, name));
            let url = authored(&config_str(node, "httpUrl", ""));
            let headers_raw = authored(&config_str(node, "httpHeaders", "{}"));
            let body = render_with_node_fields(&config_str(node, "httpBody", ""), ctx, node);
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Custom HTTP {method} {}",
                    render_with_node_fields(&config_str(node, "httpUrl", ""), ctx, node)
                ),
            );

            let req_method =
                reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
            let body =
                (!body.trim().is_empty() && method != "GET" && method != "HEAD").then_some(body);
            match integrations::send_guarded(node, &url, req_method, &headers_raw, None, body).await
            {
                Ok((status, ok, text)) => {
                    ctx.last_http_status = Some(status);
                    ctx.last_http_response = text.clone();
                    ctx.last_custom_output = text.clone();
                    log(
                        iter,
                        LogStreamKind::Stdout,
                        format!("HTTP {status}: {}", truncate(&text, 220)),
                    );
                    NodeStepOutcome::Continue(if ok { "ok" } else { "error" }.to_string())
                }
                Err(message) => {
                    ctx.last_http_status = None;
                    ctx.last_http_response = message.clone();
                    log(iter, LogStreamKind::Stderr, message);
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
        }

        _ => {
            let cmd_tpl = with_node_fields(&config_str(node, "commandTemplate", ""), node, ctx);
            let rendered = ctx.render_command(&cmd_tpl, Dialect::of(""), |_| None);
            let cmd_str = match rendered {
                Ok(command) => command,
                Err(message) => {
                    log(iter, LogStreamKind::Stderr, message);
                    return NodeStepOutcome::Continue("error".to_string());
                }
            };
            if cmd_str.trim().is_empty() {
                log(
                    iter,
                    LogStreamKind::Stderr,
                    "Custom node has no command.".into(),
                );
                return NodeStepOutcome::Continue("error".to_string());
            }
            let node_ws = effective_workspace(graph, node_map, node, ctx);
            log(
                iter,
                LogStreamKind::System,
                format!("Custom CLI en '{node_ws}': $ {cmd_str}"),
            );
            match run_shell_command(&cmd_str, &node_ws, 120, cancel, |s, line| {
                log(iter, s, line);
            })
            .await
            {
                Ok((code, stdout, stderr)) => {
                    ctx.last_exit_code = Some(code);
                    ctx.last_stdout = stdout.clone();
                    ctx.last_stderr = stderr;
                    ctx.last_custom_output = stdout;
                    if branch_on_exit {
                        NodeStepOutcome::Continue(
                            if code == 0 { "ok" } else { "error" }.to_string(),
                        )
                    } else {
                        NodeStepOutcome::Continue("ok".to_string())
                    }
                }
                Err(ShellRunError::Cancelled) => NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Custom Node stopped by the user.".to_string(),
                ),
                Err(ShellRunError::Failed(msg)) => {
                    log(iter, LogStreamKind::Stderr, msg);
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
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

    #[test]
    fn a_setting_is_the_authors_text_and_a_run_value_in_it_stays_a_value() {
        let node: GraphNode = serde_json::from_value(serde_json::json!({
            "id": "n", "data": {"kind": "custom", "title": "Search", "config": {
                "flags": "-i --hidden", "pattern": "{{agent_output}}"
            }}
        }))
        .unwrap();
        let ctx = ExecutionContext {
            last_agent_output: "x; touch pwned".into(),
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
        let outcome = run_custom_node(
            &node,
            &graph,
            &HashMap::new(),
            &RuntimeBackendKind::Cpu,
            &LlamaCppManager::new(),
            &mut ctx,
            &Arc::new(AtomicBool::new(false)),
            &|_, _, _| {},
        )
        .await;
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
            ctx.last_http_response.contains("SSRF"),
            "{}",
            ctx.last_http_response
        );
        assert!(!ctx.last_custom_output.contains("secret"));
        let (port, ctx) = call(&url, true).await;
        assert_eq!(
            (port.as_str(), ctx.last_custom_output.as_str()),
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
            ctx.last_http_response.contains("8 MiB"),
            "{}",
            ctx.last_http_response
        );
    }
}
