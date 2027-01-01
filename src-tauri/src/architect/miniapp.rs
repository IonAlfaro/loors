//! Proposes a declarative Loors interface using the user's selected model.

use super::architect_tools::chat_message;
use crate::hardware::RuntimeBackendKind;
use crate::inference::{self, llama_cpp::LlamaCppManager, ChatRequest};
use serde_json::Value;
use std::{path::Path, time::Duration};

const INSTRUCTIONS: &str = r#"Design a Loors workflow app interface. Return only one JSON object with keys name and design.
The design is {version:1,inputs:[],outputs:[],widgets:[]}. Every row has a unique id (letters, numbers,
underscore, hyphen), and a label in the user's language. Preserve IDs of rows you keep from the current design.
Input rows also have nodeId, selected from the supplied entry nodes. Output rows also have nodeId
(selected from the supplied output nodes, one port per node), format ("text" or "json") and template.
The template is a Loors value such as {{agent_output}}, {{stdout}} or {{node:existing_id}}.
Widget rows also have kind, input, output, field, valuePath, latitude, longitude, payload and wide (boolean).
Use only the kinds chat, button, form, text, list, table, metric, map. Connect widgets using the input and output IDs
you declared, or an empty string when irrelevant. Chat requires a text output and can send to an input.
Button requires an input and can send a fixed payload. Form requires an input, sends a JSON object,
and has submitLabel and fields (up to 12 rows with name, label, kind "text", "multiline", "number" or "checkbox",
and required boolean). Each field name is a distinct JSON key.
Text shows the latest value of an output or fixed content. Metric shows a scalar at field with an optional unit.
List, table and map read an array at valuePath (optional dotted path) of a JSON output.
Table can have columns (up to 8 rows with label and path), or infer them from the items.
For list, field is the optional item label property (dotted paths allowed).
For map, field labels each marker, latitude and longitude default to properties latitude and longitude.
List, table and map can send the selected item to an input. Widget order is the design order; wide spans
the two columns. Use an empty string for unused fields. Reuse an output across widgets when appropriate.
Use only supplied nodes. If a required node is absent, leave nodeId blank for the creator to connect.
Produce at most 12 inputs, 12 outputs, and 24 widgets. Do not design workflow logic, code, URLs or schedules."#;

pub(crate) async fn generate_miniapp_design(
    llama: &LlamaCppManager,
    backend: RuntimeBackendKind,
    model_path: String,
    reasoning_effort: Option<String>,
    context: Value,
) -> Result<Value, String> {
    let mut context = context;
    let attachments = context
        .as_object_mut()
        .and_then(|object| object.remove("attachments"))
        .unwrap_or(Value::Null);
    let paths = attachments.as_array().cloned().unwrap_or_default();
    if paths.len() > 12 {
        return Err("Attach at most 12 files or folders.".into());
    }
    let content = context.to_string();
    if content.len() > 96 * 1024 {
        return Err("The interface design request is too large.".into());
    }
    let mut user_content = content;
    let mut image_paths = Vec::new();
    let has_mmproj = if inference::cloud::is_cloud_model(&model_path) {
        true
    } else {
        crate::runtime::find_installed_binary(backend.clone()).is_some_and(|runtime| {
            let (config, _) = inference::resolve_load_config_with_profile(
                runtime.binary_path,
                &model_path,
                None,
                None,
            );
            config.mmproj_path.is_some()
        })
    };
    for path in paths.iter().filter_map(Value::as_str) {
        user_content.push_str(
            &super::architect_tools::attachment_note(path, has_mmproj, &mut image_paths).await,
        );
    }
    let mut user_message = chat_message("user", Some(user_content));
    user_message.image_paths = image_paths;
    let request = ChatRequest {
        messages: vec![
            chat_message("system", Some(INSTRUCTIONS.into())),
            user_message,
        ],
        tools: Vec::new(),
        temperature: 0.2,
        top_p: None,
        max_tokens: Some(6500),
        min_p: None,
        repeat_penalty: None,
        seed: None,
        reasoning_effort,
    };
    let response = tokio::time::timeout(Duration::from_secs(120), async {
        if inference::cloud::is_cloud_model(&model_path) {
            inference::cloud::chat_stream_cloud(&model_path, request, None, |_, _| {})
                .await
                .map_err(|error| error.to_string())
        } else {
            if model_path.trim().is_empty() || !Path::new(&model_path).is_file() {
                return Err("Choose a model to generate an interface.".into());
            }
            let runtime = crate::runtime::find_installed_binary(backend)
                .ok_or("Install a local runtime to use this model.")?;
            let (config, _) = inference::resolve_load_config_with_profile(
                runtime.binary_path,
                &model_path,
                None,
                None,
            );
            let lease = llama
                .lease_for_request(config, None)
                .await
                .map_err(|error| error.to_string())?;
            llama
                .chat_stream(lease.port, request, None, |_, _| {})
                .await
                .map_err(|error| error.to_string())
        }
    })
    .await
    .map_err(|_| "The interface design request timed out.")??;
    crate::schema_check::extract_json(&response.content)
        .filter(Value::is_object)
        .ok_or_else(|| "The model did not return a valid interface design.".into())
}
