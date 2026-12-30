//! The `email` node: a draft on disk, or a message sent.

use super::*;

pub(super) async fn run_email_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    match node.data.kind.as_str() {
        "email" => {
            let action = config_str(node, "action", "send").to_ascii_lowercase();
            let iter = ctx.iteration;
            let workspace = effective_workspace(graph, node_map, node, ctx);

            let email_res: Result<NodeStepOutcome, String> = async {
                match action.as_str() {
                    "fetch" => {
                        let imap = crate::email::ImapConfig {
                            host: expand_env_vars(&config_str(node, "imapHost", "")).trim().to_string(),
                            port: email_port(node, "imapPort", 993)?,
                            tls: node.data.config.get("imapTls").and_then(Value::as_bool).unwrap_or(true),
                            username: expand_env_vars(&config_str(node, "imapUser", "")).trim().to_string(),
                            password: expand_env_vars(&config_str(node, "imapPassword", "")),
                            connection: config_str(node, "connection", "").trim().to_string(),
                        };
                        let mailbox = config_str(node, "mailbox", "INBOX");
                        let search_query = ctx.render_template(&config_str(node, "searchQuery", "UNSEEN"));
                        let max_msgs = config_u64(node, "maxMessages", 10) as usize;
                        let mark_seen = node.data.config.get("markSeen").and_then(Value::as_bool).unwrap_or(false);
                        let attach_dir = Path::new(&workspace).join(".loors").join("email").join(run_id);

                        let messages = crate::email::fetch_imap_messages(
                            &imap,
                            &mailbox,
                            &search_query,
                            max_msgs,
                            mark_seen,
                            &attach_dir,
                            Path::new(&workspace),
                            None,
                            |_, _| true,
                        ).await?;
                        ctx.last_email_from.clear();
                        ctx.last_email_subject.clear();
                        ctx.last_email_message_id.clear();
                        ctx.last_email_attachments = "[]".into();
                        if let Some(first) = messages.first() {
                            ctx.last_email_from = first.from.clone();
                            ctx.last_email_subject = first.subject.clone();
                            ctx.last_email_message_id = first.message_id.clone();
                            ctx.last_email_attachments = serde_json::to_string(&first.attachments)
                                .unwrap_or_else(|_| "[]".to_string());
                        }
                        let json_out = serde_json::to_string(&messages).unwrap_or_else(|_| "[]".to_string());
                        ctx.last_email_output = json_out.clone();
                        ctx.node_outputs.insert(node.id.clone(), json_out.clone());
                        ctx.node_outputs.insert(node.data.title.clone(), json_out);
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Email Fetch: {} message(s) read from '{}'.", messages.len(), mailbox),
                        );
                        Ok(NodeStepOutcome::Continue("ok".to_string()))
                    }
                    "draft" | "send" => {
                        let from = ctx.render_template(&expand_env_vars(&config_str(node, "from", ""))).trim().to_string();
                        let to = parse_email_list(&ctx.render_template(&expand_env_vars(&config_str(node, "to", ""))));
                        let cc = parse_email_list(&ctx.render_template(&expand_env_vars(&config_str(node, "cc", ""))));
                        let subject = ctx.render_template(&config_str(node, "subject", "(no subject)"));
                        let body = ctx.render_template(&config_str(node, "bodyTemplate", "{{agent_output}}"));
                        let html = node.data.config.get("html").and_then(Value::as_bool).unwrap_or(false);
                        let in_reply_to = {
                            let r = ctx.render_template(&config_str(node, "inReplyTo", ""));
                            if r.trim().is_empty() { None } else { Some(r.trim().to_string()) }
                        };
                        let att_raw = ctx.render_template(&config_str(node, "attachmentsTemplate", ""));
                        let attachment_paths = parse_attachment_paths(&att_raw, &workspace)?;

                        let outbound = crate::email::OutboundEmail {
                            from: if from.is_empty() {
                                expand_env_vars(&config_str(node, "smtpUser", &config_str(node, "imapUser", "loors@localhost")))
                            } else {
                                from
                            },
                            to: to.clone(),
                            cc,
                            subject: subject.clone(),
                            body,
                            html,
                            in_reply_to,
                            attachment_paths: attachment_paths.clone(),
                        };
                        let raw_rfc5322 = crate::email::build_rfc5322_email(&outbound)?;

                        if action == "send" {
                            let smtp = crate::email::SmtpConfig {
                                host: expand_env_vars(&config_str(node, "smtpHost", "")).trim().to_string(),
                                port: email_port(node, "smtpPort", 587)?,
                                tls_mode: config_str(node, "smtpTlsMode", "starttls"),
                                username: expand_env_vars(&config_str(node, "smtpUser", "")).trim().to_string(),
                                password: expand_env_vars(&config_str(node, "smtpPassword", "")),
                                connection: config_str(node, "connection", "").trim().to_string(),
                            };
                            let smtp_resp = crate::email::send_smtp_email(&smtp, &outbound, &raw_rfc5322).await?;
                            let out = serde_json::json!({
                                "status": "sent",
                                "to": to,
                                "subject": subject,
                                "attachments": attachment_paths.len(),
                                "server": smtp_resp,
                            }).to_string();
                            ctx.last_email_output = out.clone();
                            ctx.node_outputs.insert(node.id.clone(), out.clone());
                            ctx.node_outputs.insert(node.data.title.clone(), out);
                            log(iter, LogStreamKind::System, format!("Email sent to {}", to.join(", ")));
                            Ok(NodeStepOutcome::Continue("ok".to_string()))
                        } else {
                            let imap_host = expand_env_vars(&config_str(node, "imapHost", "")).trim().to_string();
                            let eml_rel = config_str(node, "emlPath", "").replace("{{run_id}}", run_id);
                            let eml_rel = ctx.render_template(&eml_rel).trim().to_string();
                            if imap_host.is_empty() && eml_rel.is_empty() {
                                return Err("Draft mode requires configuring IMAP (Drafts) or an .eml path in the workspace.".into());
                            }
                            let mut saved_eml: Option<String> = None;
                            if !eml_rel.is_empty() {
                                let target = crate::tools::resolve_safe_path(&workspace, &eml_rel)?;
                                if let Some(parent) = target.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                std::fs::write(&target, &raw_rfc5322)
                                    .map_err(|e| format!("Could not save the .eml draft: {e}"))?;
                                saved_eml = Some(eml_rel.clone());
                            }
                            let drafts_mailbox = config_str(node, "draftsMailbox", "Drafts");
                            if !imap_host.is_empty() {
                                let imap = crate::email::ImapConfig {
                                    host: imap_host,
                                    port: email_port(node, "imapPort", 993)?,
                                    tls: node.data.config.get("imapTls").and_then(Value::as_bool).unwrap_or(true),
                                    username: expand_env_vars(&config_str(node, "imapUser", "")).trim().to_string(),
                                    password: expand_env_vars(&config_str(node, "imapPassword", "")),
                                    connection: config_str(node, "connection", "").trim().to_string(),
                                };
                                crate::email::append_imap_draft(&imap, &drafts_mailbox, &raw_rfc5322).await?;
                            }
                            let out = serde_json::json!({
                                "status": "draft",
                                "to": to,
                                "subject": subject,
                                "mailbox": drafts_mailbox,
                                "eml_path": saved_eml,
                            }).to_string();
                            ctx.last_email_output = out.clone();
                            ctx.node_outputs.insert(node.id.clone(), out.clone());
                            ctx.node_outputs.insert(node.data.title.clone(), out);
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("Draft saved (mailbox='{}', eml={:?}).", drafts_mailbox, saved_eml),
                            );
                            Ok(NodeStepOutcome::Continue("ok".to_string()))
                        }
                    }
                    other => Err(format!("Unsupported email action: '{other}' (use fetch, send or draft).")),
                }
            }.await;

            match email_res {
                Ok(outcome) => outcome,
                Err(msg) => {
                    ctx.last_email_output = msg.clone();
                    ctx.last_stderr = msg.clone();
                    log(iter, LogStreamKind::Stderr, msg.clone());
                    if find_next_node(&graph.edges, &node.id, "error").is_some() {
                        NodeStepOutcome::Continue("error".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg)
                    }
                }
            }
        }
        _ => NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Invalid email node dispatch".into()),
    }
}
