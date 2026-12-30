//! Small pieces several nodes share: settings with `${VARIABLES}`, routes and typed parameters.

use super::*;

/// What a run inside another one (a branch, a sub-workflow) passes on to it: its log and the
/// whole life of its human gates, but not its own steps or its end.
pub(super) fn concerns_the_parent(event: &EngineEvent) -> bool {
    matches!(
        event,
        EngineEvent::NodeLog { .. }
            | EngineEvent::HumanGateWaiting { .. }
            | EngineEvent::HumanGateSla { .. }
            | EngineEvent::HumanGateResolved { .. }
    )
}

pub(super) fn judge_unavailable(reason: &str) -> NodeStepOutcome {
    NodeStepOutcome::Finish(
        RunOutcomeKind::Failed,
        format!("Evaluation unavailable: {reason}."),
    )
}

pub(super) struct DispatcherRoute {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) description: String,
}

pub(super) fn email_port(node: &GraphNode, key: &str, default: u16) -> Result<u16, String> {
    let port = config_u64(node, key, u64::from(default));
    u16::try_from(port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("{key}: port out of range"))
}

/// Email channel of a Human Gate: needs recipients plus SMTP (send) and IMAP (read replies).
pub(super) fn gate_email_config(
    node: &GraphNode,
) -> Option<super::super::gate_channels::EmailGateConfig> {
    let get = |key: &str| {
        expand_env_vars(&config_str(node, key, ""))
            .trim()
            .to_string()
    };
    let to = parse_email_list(&get("emailTo"));
    let smtp_host = get("emailSmtpHost");
    let imap_host = get("emailImapHost");
    if to.is_empty() || smtp_host.is_empty() || imap_host.is_empty() {
        return None;
    }
    let smtp_user = get("emailSmtpUser");
    let smtp_password = expand_env_vars(&config_str(node, "emailSmtpPassword", ""));
    let imap_user = Some(get("emailImapUser"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_user.clone());
    let imap_password = Some(expand_env_vars(&config_str(node, "emailImapPassword", "")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_password.clone());
    let port = |key: &str, default: u16| {
        u16::try_from(config_u64(node, key, u64::from(default)))
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(default)
    };
    let from = Some(get("emailFrom"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_user.clone());
    Some(super::super::gate_channels::EmailGateConfig {
        smtp: crate::email::SmtpConfig {
            host: smtp_host,
            port: port("emailSmtpPort", 587),
            tls_mode: Some(config_str(node, "emailSmtpTlsMode", "starttls"))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "starttls".to_string()),
            username: smtp_user,
            password: smtp_password,
            connection: String::new(),
        },
        imap: crate::email::ImapConfig {
            host: imap_host,
            port: port("emailImapPort", 993),
            tls: node
                .data
                .config
                .get("emailImapTls")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            username: imap_user,
            password: imap_password,
            connection: String::new(),
        },
        from,
        to,
        include_diff: node
            .data
            .config
            .get("includeDiffInMessage")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// One entry of a database node's `paramsTemplate`. Strings are rendered on their own;
/// `{"type": "int|float|bool|text|json", "value": "{{x}}"}` converts the rendered text,
/// which is how values that arrive as text (LLM output, stdout) reach numeric columns.
pub(super) fn db_param(ctx: &ExecutionContext, index: usize, item: Value) -> Result<Value, String> {
    let label = index + 1;
    match item {
        Value::String(s) => Ok(Value::String(ctx.render_template(&s))),
        Value::Object(map) => {
            let ty = map
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let raw = match map.get("value") {
                Some(Value::String(s)) => ctx.render_template(s),
                Some(Value::Null) | None => return Ok(Value::Null),
                Some(other) => other.to_string(),
            };
            let text = raw.trim();
            let bad =
                |what: &str| format!("Parameter {label}: «{}» is not {what}.", truncate(text, 40));
            match ty.as_str() {
                "int" | "integer" => text
                    .parse::<i64>()
                    .map(Value::from)
                    .map_err(|_| bad("a whole number")),
                "float" | "number" | "double" => text
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .ok_or_else(|| bad("a number")),
                "bool" | "boolean" => match text.to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" | "si" | "sí" => Ok(Value::Bool(true)),
                    "false" | "0" | "no" => Ok(Value::Bool(false)),
                    _ => Err(bad("true or false")),
                },
                "text" | "string" => Ok(Value::String(raw)),
                "json" => serde_json::from_str(text).map_err(|_| bad("valid JSON")),
                other => Err(format!(
                    "Parameter {label}: invalid type '{other}' (int, float, bool, text or json)."
                )),
            }
        }
        other => Ok(other),
    }
}

/// Renders a setting that may use `${VAR}`. The setting is expanded before the run's data goes
/// in, so data (an e-mail subject, a model's answer) cannot name an environment variable.
pub(super) fn render_authored(
    ctx: &ExecutionContext,
    template: &str,
    extra: impl Fn(&str) -> Option<String>,
) -> String {
    ctx.render_template_with(&expand_env_vars(template), |name| {
        extra(name).map(|value| expand_env_vars(&value))
    })
}

#[cfg(test)]
#[test]
fn data_from_the_run_cannot_name_an_environment_variable() {
    let ctx = ExecutionContext {
        last: LastOutputs {
            email: crate::engine::types::EmailAnswer {
                subject: "${PATH}".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let rendered = render_authored(&ctx, "q={{email_subject}}&f={{field}}", |name| {
        (name == "field").then(|| "${LOORS_UNSET_FOR_TEST}x".to_string())
    });
    assert_eq!(rendered, "q=${PATH}&f=x");
}

pub(super) fn render_with_node_fields(
    template: &str,
    ctx: &ExecutionContext,
    node: &GraphNode,
) -> String {
    // One pass: a value that arrived from outside cannot ask for one of the node's settings.
    ctx.render_template_with(template, |name| node_field(node, name))
}

/// A custom node's own setting, usable as a variable in its templates.
pub(super) fn node_field(node: &GraphNode, name: &str) -> Option<String> {
    match node.data.config.get(name)? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(super) fn record_node_output(ctx: &mut ExecutionContext, node: &GraphNode) {
    let val = match node.data.kind.main_output() {
        MainOutput::Agent => &ctx.last.agent_output,
        MainOutput::Stdout => &ctx.last.stdout,
        MainOutput::JudgeReason => &ctx.last.judge_reason,
        MainOutput::Email => &ctx.last.email.output,
        MainOutput::Memory => &ctx.last.memory,
        MainOutput::Knowledge => &ctx.last.rag_context,
        MainOutput::HttpResponse => &ctx.last.http.response,
        MainOutput::DatabaseResult => &ctx.last.db.result,
        MainOutput::Custom => &ctx.last.custom_output,
        MainOutput::CurrentItem => &ctx.item.value,
        MainOutput::GitDiff => match config_str(node, "mode", "diff").as_str() {
            // These keep what they did, not a diff.
            "delivery_branch" | "delivery_publish" => return,
            _ => &ctx.last.git_diff,
        },
        MainOutput::Own => return,
    }
    .clone();
    ctx.node_outputs.insert(node.id.clone(), val.clone());
    ctx.node_outputs.insert(node.data.title.clone(), val);
}

/// A step that failed produced nothing: without this its last good output, from an earlier item
/// or cycle, would pass for the result of this one.
pub(super) fn forget_node_output(ctx: &mut ExecutionContext, node: &GraphNode) {
    ctx.node_outputs.insert(node.id.clone(), String::new());
    ctx.node_outputs
        .insert(node.data.title.clone(), String::new());
}
