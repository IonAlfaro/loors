//! What Loors connects to: cloud providers, MCP servers and accounts.

use crate::headless::rpc::get_str;
use crate::headless::status::{public_cloud_providers, public_mcp_servers};
use crate::headless::HeadlessState;
use crate::inference;
use crate::mcp::{McpServerConfig, SavedMcpServer};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    _state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "get_cloud_providers" => Ok(json!(public_cloud_providers())),
        "save_cloud_providers" => {
            let providers: Vec<inference::cloud::CloudProviderConfig> =
                serde_json::from_value(args.get("providers").cloned().unwrap_or(json!([])))
                    .map_err(|e| format!("Invalid providers: {e}"))?;
            inference::cloud::save_public_cloud_providers(&providers)?;
            Ok(json!(null))
        }
        "fetch_cloud_provider_models" => {
            let provider: inference::cloud::CloudProviderConfig =
                serde_json::from_value(args.get("provider").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid provider: {e}"))?;
            let models = inference::cloud::fetch_public_provider_models(provider).await?;
            Ok(json!(models))
        }
        "get_mcp_servers" => Ok(json!(public_mcp_servers())),
        "save_mcp_servers" => {
            let servers: Vec<SavedMcpServer> =
                serde_json::from_value(args.get("servers").cloned().unwrap_or(json!([])))
                    .map_err(|_| "Invalid MCP servers configuration")?;
            crate::mcp::save_public_mcp_servers(&servers)?;
            Ok(json!(null))
        }
        "test_mcp_server" => {
            let config: McpServerConfig =
                serde_json::from_value(args.get("config").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid MCP config: {e}"))?;
            let workspace = get_str(args, &["workspace"]);
            let tools = crate::mcp::probe_public_mcp_server(config, workspace).await?;
            Ok(json!(tools))
        }
        "list_connections" => crate::connections::list_status()
            .await
            .map(|rows| json!(rows)),
        "save_connection" => {
            let connection: crate::connections::Connection = serde_json::from_value(
                args.get("connection")
                    .cloned()
                    .ok_or("save_connection needs a connection")?,
            )
            .map_err(|e| format!("Invalid connection: {e}"))?;
            crate::connections::save_connection(connection).map(|saved| json!(saved))
        }
        "delete_connection" => {
            let id = get_str(args, &["id"]);
            if crate::connections::delete_connection(&id)? {
                Ok(json!({ "id": id }))
            } else {
                Err("No such connection.".into())
            }
        }
        "authorize_connection_start" => {
            crate::connections::authorize_start(&get_str(args, &["id"]))
                .await
                .map(|d| json!(d))
        }
        "authorize_connection_poll" => crate::connections::authorize_poll(&get_str(args, &["id"]))
            .await
            .map(|p| json!(p)),
        _ => return Ok(None),
    };
    result.map(Some)
}
