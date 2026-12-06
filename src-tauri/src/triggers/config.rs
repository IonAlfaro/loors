use super::*;

/// Parses and validates the embedded `trigger` node of a workflow graph.
pub fn parse_trigger_config(graph: &WorkflowGraph) -> Result<ParsedTriggerConfig, String> {
    let trig = graph
        .nodes
        .iter()
        .find(|n| n.data.kind == "trigger")
        .ok_or_else(|| {
            format!(
                "Workflow '{}' has no 'trigger' node; add a Trigger node (cron, interval, webhook, telegram, or email) to run it as a service.",
                graph.name
            )
        })?;
    let cfg = &trig.data.config;
    let trigger_type = cfg_str(cfg, &["triggerType"]).to_ascii_lowercase();
    let trigger_type = if trigger_type.is_empty() {
        "webhook".to_string()
    } else {
        trigger_type
    };

    let spec = match trigger_type.as_str() {
        "webhook" => {
            let host = {
                let h = expand_env_vars(&cfg_str(cfg, &["webhookHost"]));
                if h.trim().is_empty() {
                    "127.0.0.1".to_string()
                } else {
                    h.trim().to_string()
                }
            };
            let port_u64 = cfg_u64(cfg, &["webhookPort"], 14290);
            // 0 = no port of its own: the service is reached only at `/webhooks/<id>` on `serve`.
            let port =
                u16::try_from(port_u64).map_err(|_| "Invalid webhookPort (expected 0..=65535)")?;
            let signature_scheme = SignatureScheme::from_config(
                &cfg_str(cfg, &["webhookSignatureMode"]),
                &cfg_str(cfg, &["webhookSignatureHeader"]),
                &cfg_str(cfg, &["webhookSignaturePrefix"]),
            )?;
            let raw_token = cfg_str(cfg, &["webhookToken", "authToken"]);
            let raw_secret = expand_env_vars(&cfg_str(cfg, &["webhookSigningSecret"]));
            let signing_secret = match raw_secret.trim() {
                "" => None,
                secret if secret.len() >= 16 && secret.bytes().all(|b| b.is_ascii_graphic()) => Some(secret.to_string()),
                _ => return Err("Webhook trigger: webhookSigningSecret must be at least 16 printable ASCII characters".into()),
            };
            // A signing secret can stand in for the Bearer token (senders such as GitHub cannot send one).
            let auth_token = if signing_secret.is_some() && raw_token.trim().is_empty() {
                String::new()
            } else {
                validate_trigger_token(&raw_token, "Webhook trigger")?
            };
            TriggerSpec::Webhook {
                host,
                port,
                auth_token,
                signing_secret,
                signature_scheme,
            }
        }
        "interval" => {
            let minutes = cfg_u64(cfg, &["intervalMinutes"], 30).max(1);
            let run_on_start = cfg_bool(cfg, &["runOnStart"], false);
            TriggerSpec::Interval {
                minutes,
                run_on_start,
            }
        }
        "cron" => {
            let raw_expr = cfg_str(cfg, &["cronExpr", "cronExpression"]);
            if raw_expr.is_empty() {
                return Err(
                    "Cron trigger requires a non-empty 'cronExpr' (e.g. '0 * * * *' or '@hourly')"
                        .into(),
                );
            }
            let schedule = cron::CronSchedule::parse(&raw_expr)?
                .with_timezone(&cfg_str(cfg, &["cronTimezone", "timezone"]))?;
            let run_on_start = cfg_bool(cfg, &["runOnStart"], false);
            TriggerSpec::Cron {
                schedule,
                run_on_start,
            }
        }
        "telegram" => {
            let raw_token = cfg_str(cfg, &["botToken"]);
            let bot_token = expand_env_vars(&raw_token).trim().to_string();
            if bot_token.is_empty() {
                return Err(
                    "Telegram trigger requires 'botToken' (supports ${TELEGRAM_BOT_TOKEN})".into(),
                );
            }
            let allowed_chat_ids =
                parse_csv_list(&cfg_str(cfg, &["allowedChatId", "allowedChatIds"]));
            if allowed_chat_ids.is_empty() {
                return Err("Telegram trigger requires at least one 'allowedChatId' (fail-closed security policy)".into());
            }
            TriggerSpec::Telegram {
                bot_token,
                allowed_chat_ids,
            }
        }
        "slack" => {
            let app_token = expand_env_vars(&cfg_str(cfg, &["slackAppToken"]))
                .trim()
                .to_string();
            if !app_token.starts_with("xapp-") {
                return Err("Slack trigger requires 'slackAppToken' (an app-level token starting with xapp-, supports ${SLACK_APP_TOKEN})".into());
            }
            let bot_token = Some(
                expand_env_vars(&cfg_str(cfg, &["slackBotToken"]))
                    .trim()
                    .to_string(),
            )
            .filter(|t| !t.is_empty());
            let allowed_channels = parse_csv_list(&cfg_str(cfg, &["slackAllowedChannels"]));
            let allowed_users = parse_csv_list(&cfg_str(cfg, &["slackAllowedUsers"]));
            if allowed_channels.is_empty() && allowed_users.is_empty() {
                return Err("Slack trigger requires 'slackAllowedChannels' or 'slackAllowedUsers' (fail-closed security policy)".into());
            }
            TriggerSpec::Slack {
                app_token,
                bot_token,
                allowed_channels,
                allowed_users,
            }
        }
        "email" => {
            let mode = cfg_str(cfg, &["emailMode"]).to_ascii_lowercase();
            let allowed_senders: Vec<String> =
                parse_csv_list(&cfg_str(cfg, &["emailAllowedSenders"]))
                    .into_iter()
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
            if mode == "imap" {
                let host = expand_env_vars(&cfg_str(cfg, &["imapHost"]))
                    .trim()
                    .to_string();
                if host.is_empty() {
                    return Err("IMAP email trigger requires 'imapHost'".into());
                }
                let port_u64 = cfg_u64(cfg, &["imapPort"], 993);
                let port = u16::try_from(port_u64)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or("Invalid imapPort (expected 1..=65535)")?;
                let tls = cfg_bool(cfg, &["imapTls"], true);
                if !tls && !crate::email::is_loopback_host(&host) {
                    return Err("Remote IMAP email trigger must use TLS".into());
                }
                let username = expand_env_vars(&cfg_str(cfg, &["imapUser"]))
                    .trim()
                    .to_string();
                let password = expand_env_vars(&cfg_str(cfg, &["imapPassword"]));
                if username.is_empty()
                    || (password.is_empty() && cfg_str(cfg, &["connection"]).is_empty())
                {
                    return Err("IMAP email trigger requires 'imapUser' and 'imapPassword' (or an OAuth 'connection')".into());
                }
                let mailbox = {
                    let m = cfg_str(cfg, &["imapMailbox"]);
                    if m.is_empty() {
                        "INBOX".to_string()
                    } else {
                        m
                    }
                };
                let search_query = {
                    let q = cfg_str(cfg, &["imapSearch"]);
                    if q.is_empty() {
                        "UNSEEN".to_string()
                    } else {
                        q
                    }
                };
                let poll_seconds = cfg_u64(cfg, &["emailPollSeconds"], 60).clamp(15, 86_400);
                let mark_seen = cfg_bool(cfg, &["imapMarkSeen"], false);
                TriggerSpec::EmailImap {
                    imap: crate::email::ImapConfig {
                        host,
                        port,
                        tls,
                        username,
                        password,
                        connection: cfg_str(cfg, &["connection"]),
                    },
                    mailbox,
                    search_query,
                    poll_seconds,
                    mark_seen,
                    allowed_senders,
                }
            } else if mode == "poll_api" || mode == "poll" {
                let url = validate_email_poll_url(&cfg_str(cfg, &["emailPollUrl"]))?;
                let raw_tok = cfg_str(cfg, &["emailPollToken", "emailAuthToken"]);
                let auth_token = if raw_tok.is_empty() {
                    None
                } else {
                    let expanded = expand_env_vars(&raw_tok).trim().to_string();
                    if expanded.is_empty() {
                        return Err(
                            "Email poll auth token env variable resolved to empty string".into(),
                        );
                    }
                    Some(expanded)
                };
                let poll_seconds = cfg_u64(cfg, &["emailPollSeconds"], 60).clamp(15, 86_400);
                TriggerSpec::EmailPollApi {
                    url,
                    auth_token,
                    poll_seconds,
                    allowed_senders,
                }
            } else {
                let host = {
                    let h = expand_env_vars(&cfg_str(cfg, &["emailWebhookHost", "webhookHost"]));
                    if h.trim().is_empty() {
                        "127.0.0.1".to_string()
                    } else {
                        h.trim().to_string()
                    }
                };
                let port_u64 = cfg_u64(cfg, &["emailWebhookPort", "webhookPort"], 14291);
                let port = u16::try_from(port_u64)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or("Invalid emailWebhookPort (expected 1..=65535)")?;
                let raw_tok = cfg_str(cfg, &["emailAuthToken", "webhookToken", "authToken"]);
                let auth_token = validate_trigger_token(&raw_tok, "Email webhook trigger")?;
                TriggerSpec::EmailWebhook {
                    host,
                    port,
                    auth_token,
                    allowed_senders,
                }
            }
        }
        other => {
            return Err(format!(
                "Unsupported triggerType '{other}' (expected webhook, interval, cron, telegram, email, or slack)"
            ));
        }
    };

    let default_concurrency = match &spec {
        TriggerSpec::Interval { .. } | TriggerSpec::Cron { .. } => ConcurrencyPolicy::Skip,
        _ => ConcurrencyPolicy::Queue,
    };
    let (concurrency, max_concurrent) = trigger_concurrency(graph, default_concurrency)?;
    Ok(ParsedTriggerConfig {
        spec,
        concurrency,
        max_concurrent,
    })
}
