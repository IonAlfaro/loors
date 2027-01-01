//! What is refused before a load: unsafe extra arguments and missing files.

use std::path::Path;

/// Extra arguments are tuning-only. Never permit overriding the model path,
/// networking, file access, context budget, parallelism or managed runtime flags.
pub(crate) fn validated_extra_args(raw: &str) -> Result<Vec<String>, String> {
    if raw.len() > 4096 {
        return Err("Additional llama.cpp flags exceed 4096 bytes".into());
    }
    let mut tokens = raw.split_whitespace();
    let mut args = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(token) = tokens.next() {
        let (flag, inline_value) = match token.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (token, None),
        };
        if !matches!(
            flag,
            "--rope-scaling"
                | "--rope-scale"
                | "--rope-freq-base"
                | "--rope-freq-scale"
                | "--yarn-orig-ctx"
                | "--yarn-ext-factor"
                | "--yarn-attn-factor"
                | "--yarn-beta-fast"
                | "--yarn-beta-slow"
                | "--reasoning-budget"
                | "--no-host"
        ) {
            return Err(format!("Unsupported additional llama.cpp flag: {flag}. Use the managed settings for model, context and runtime options."));
        }
        if !seen.insert(flag) {
            return Err(format!("Duplicate additional llama.cpp flag: {flag}"));
        }
        if flag == "--no-host" {
            if inline_value.is_some() {
                return Err(format!("{flag} does not take a value"));
            }
            args.push(flag.to_owned());
            continue;
        }
        let value = inline_value
            .or_else(|| tokens.next())
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        let valid = match flag {
            "--rope-scaling" => matches!(value, "none" | "linear" | "yarn"),
            "--yarn-orig-ctx" => value.parse::<u32>().is_ok_and(|v| v > 0),
            "--reasoning-budget" => value.parse::<i32>().is_ok_and(|v| v >= -1),
            "--yarn-ext-factor" => value
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && v >= -1.0),
            _ => value.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.0),
        };
        if !valid {
            return Err(format!("Invalid value for {flag}"));
        }
        args.push(flag.to_owned());
        args.push(value.to_owned());
    }
    Ok(args)
}

pub(crate) fn validate_model_files(
    model_path: &str,
    projector: Option<&str>,
) -> Result<String, String> {
    let path = Path::new(model_path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid model filename")?;
    if !name.to_ascii_lowercase().ends_with(".gguf") {
        return Err("Select a GGUF language model".into());
    }
    let first = if let Some((prefix, _, count)) = crate::models::split_gguf_name(name) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .ok_or("Invalid GGUF extension")?;
        path.with_file_name(format!("{prefix}-00001-of-{count:05}.{ext}"))
    } else {
        path.to_path_buf()
    };
    if crate::models::gguf_weight_bytes(&first).is_none() {
        return Err(format!(
            "Missing, empty or incomplete GGUF model: {}",
            first.display()
        ));
    }
    let model_metadata = super::super::gguf_metadata::read_metadata(&first);
    if model_metadata
        .as_ref()
        .is_some_and(|m| m.architecture == "clip")
        || (model_metadata.is_none() && name.to_ascii_lowercase().contains("mmproj"))
    {
        return Err("Select a GGUF language model, not a multimodal projector".into());
    }
    if let Some(projector) = projector {
        let p = Path::new(projector);
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".gguf")
            || crate::models::split_gguf_name(name).is_some()
            || crate::models::gguf_weight_bytes(p).is_none()
        {
            return Err(format!(
                "Missing or invalid multimodal projector: {projector}"
            ));
        }
        // llama.cpp's mtmd projectors use the GGUF clip architecture.
        // This identifies the file role, not compatibility with the text model.
        let metadata = super::super::gguf_metadata::read_metadata(p)
            .ok_or_else(|| format!("Cannot read GGUF projector metadata: {projector}"))?;
        if metadata.architecture != "clip" {
            return Err(format!(
                "Expected a multimodal projector (clip architecture), found {}: {projector}",
                metadata.architecture
            ));
        }
    }
    first
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Invalid GGUF path encoding".into())
}

pub(super) fn short_model_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .to_string()
}
