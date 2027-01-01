//! Workflows: the library, custom nodes, starting and stopping runs, human gates and the
//! Workflow Designer.

use crate::architect::{
    ensure_and_load_architect_skill, run_architect_chat, ArchitectMessageInput,
};
use crate::custom_nodes::{delete_custom_node, list_custom_nodes, save_custom_node, CustomNodeDef};
use crate::engine::executor::push_live_instruction;
use crate::engine::{HumanDecision, WorkflowGraph};
use crate::headless::rpc::{dispatch_rpc_as, get_opt_str, get_str, parse_backend, RpcAccess};
use crate::headless::HeadlessState;
use crate::inference;
use crate::skills::discover_skills;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "generate_miniapp_design" => {
            crate::architect::generate_miniapp_design(
                &state.engine.llama,
                parse_backend(args),
                get_str(args, &["modelPath"]),
                args.get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                args.get("context").cloned().unwrap_or(Value::Null),
            )
            .await
        }
        "list_saved_workflows" => Ok(json!(
            crate::workflow_library::list_saved_workflows_blocking()
        )),
        "save_workflow_to_library" => {
            let name = get_str(args, &["name"]);
            let content = get_str(args, &["content"]);
            let create_only = args.get("createOnly").and_then(Value::as_bool);
            let path = crate::workflow_library::save_workflow_to_library_blocking(
                name,
                content,
                create_only,
            )?;
            Ok(json!(path))
        }
        "load_workflow_from_library" => {
            let path = get_str(args, &["path"]);
            let content = crate::workflow_library::load_workflow_from_library_blocking(path)?;
            Ok(json!(content))
        }
        "delete_workflow_from_library" => {
            let path = get_str(args, &["path"]);
            crate::workflow_library::delete_workflow_from_library_blocking(path)?;
            Ok(json!(null))
        }
        "list_custom_nodes" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(list_custom_nodes(&workspace)))
        }
        "save_custom_node" => {
            let def: CustomNodeDef =
                serde_json::from_value(args.get("def").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid custom node: {e}"))?;
            Ok(json!(save_custom_node(def)?))
        }
        "delete_custom_node" => {
            let id = get_str(args, &["id"]);
            delete_custom_node(&id)?;
            Ok(json!(null))
        }
        "list_skills" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(discover_skills(&workspace)))
        }
        "list_published_workflows" => Ok(json!(crate::operator::list_published())),
        "launch_published_workflow" => {
            let name = get_str(args, &["name"]);
            let graph =
                crate::operator::launch_graph(&name, args.get("inputs").unwrap_or(&Value::Null))?;
            // Each launch has a tab of its own: starting a run cancels the previous one on the same tab.
            let tab = format!(
                "operator-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let started = json!({
                "graph": graph,
                "tabId": tab,
                "backend": args.get("backend").cloned().unwrap_or(Value::Null),
                "__principal": args.get("__principal").cloned().unwrap_or(Value::Null),
            });
            // The graph comes from the server's library, so it may be started with the engine's own rights.
            let run_id = Box::pin(dispatch_rpc_as(
                state.clone(),
                RpcAccess::Full,
                "start_workflow",
                started,
            ))
            .await?;
            Ok(json!({ "runId": run_id, "workflow": name }))
        }
        "start_workflow" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(args);
            let start_node_id = get_opt_str(args, &["startNodeId", "start_node_id"]);
            let tab_id =
                get_opt_str(args, &["tabId", "tab_id"]).unwrap_or_else(|| "default".to_string());
            let emit_tid = tab_id.clone();
            let st = state.clone();
            let run_id = state.engine.start_run_in_tab_with_context(
                Some(tab_id),
                graph,
                backend,
                start_node_id,
                args.get("freshStart").and_then(Value::as_bool) != Some(true),
                move |ev| {
                    let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("tabId".to_string(), json!(emit_tid));
                    }
                    st.emit_event("loors://engine-event", val);
                },
            )?;
            crate::runstore::run_started_by(
                &run_id,
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local"),
            );
            Ok(json!(run_id))
        }
        "stop_workflow" => {
            let tab_id = get_opt_str(args, &["tabId", "tab_id"]);
            let _ = state.engine.stop_run_for(tab_id.as_deref());
            Ok(json!(null))
        }
        "send_agent_instruction" => {
            let text = get_str(args, &["instruction", "text"]);
            if !text.trim().is_empty() {
                push_live_instruction(text.trim().to_string())?;
            }
            Ok(json!(null))
        }
        "resolve_human_gate" => {
            let mut decision: HumanDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid decision: {e}"))?;
            // Set by the HTTP layer from the verified token; clients cannot supply it.
            decision.channel = Some(
                args.get("__channel")
                    .and_then(Value::as_str)
                    .unwrap_or("api")
                    .to_string(),
            );
            decision.decided_by = Some(
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_string(),
            );
            let tab_id = get_opt_str(args, &["tabId", "tab_id"]);
            let request_id = decision.request_id.clone();
            if !decision.approved {
                decision.data = None;
            }
            crate::engine::gate_form::authorize_decision(&decision)?;
            // The decision is stored first, so it survives a restart and the first answer wins. A run
            // that is waiting in this process is woken up right away; any other picks it up from the history.
            let stored = crate::runstore::with_current(|store| -> Result<Option<bool>, String> {
                match store.get_gate(&request_id)? {
                    None => Ok(None),
                    Some(_) => store
                        .decide_gate_with_data(
                            &request_id,
                            decision.approved,
                            decision.feedback.as_deref(),
                            decision.channel.as_deref(),
                            decision.decided_by.as_deref(),
                            decision.data.as_ref(),
                        )
                        .map(Some),
                }
            })
            .transpose()?
            .flatten();
            match stored {
                Some(false) => {
                    return Err("This Human Gate was already decided or is closed.".into())
                }
                Some(true) => {
                    let _ = state
                        .engine
                        .resolve_human_gate_for(tab_id.as_deref(), decision);
                }
                None => state
                    .engine
                    .resolve_human_gate_for(tab_id.as_deref(), decision)?,
            }
            state.forget_pending_gate(&request_id);
            Ok(json!(null))
        }
        "list_pending_gates" => Ok(json!(state.list_pending_gates())),
        "get_engine_busy_state" => Ok(json!({
            "harnessRunning": state.engine.is_running(),
            "agentRunning": state.agent.is_running(),
        })),
        "get_architect_skill_info" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(ensure_and_load_architect_skill(&workspace).1))
        }
        "stop_architect_chat" => {
            state.architect.stop_turn();
            Ok(json!(null))
        }
        "architect_chat" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let is_cloud = inference::cloud::is_cloud_model(&model_path);
            let backend = parse_backend(args);
            let context_size = args
                .get("contextSize")
                .or_else(|| args.get("context_size"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let reasoning_effort = get_opt_str(args, &["reasoningEffort", "reasoning_effort"]);
            let messages: Vec<ArchitectMessageInput> =
                serde_json::from_value(args.get("messages").cloned().unwrap_or(json!([])))
                    .map_err(|e| format!("Invalid messages: {e}"))?;
            let current_graph_json = get_str(args, &["currentGraphJson", "current_graph_json"]);

            let turn = state.architect.start_guard();
            let cancel = &turn.cancel;
            let (port, has_mmproj, cloud_opt, _runtime_lease) = if is_cloud {
                (0u16, true, Some(model_path.as_str()), None)
            } else {
                let rt = crate::runtime::find_installed_binary(backend)
                    .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
                let (cfg, _) = inference::resolve_load_config_with_profile(
                    rt.binary_path,
                    &model_path,
                    context_size,
                    None,
                );
                let has_mm = cfg.mmproj_path.is_some();
                let lease = state
                    .engine
                    .llama
                    .lease_for_request(cfg, Some(cancel))
                    .await
                    .map_err(|error| error.to_string())?;
                (lease.port, has_mm, None, Some(lease))
            };

            let st = state.clone();
            let reply = run_architect_chat(
                &state.engine.llama,
                cloud_opt,
                port,
                crate::architect::ArchitectRequest {
                    messages,
                    current_graph_json,
                    reasoning_effort,
                    has_mmproj,
                },
                Some(cancel),
                move |ev| {
                    st.emit_event("loors://architect-event", ev);
                },
            )
            .await;
            Ok(json!(reply?))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
