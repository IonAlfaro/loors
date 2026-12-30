//! The `email` node: reads a mailbox, leaves a draft or sends a message.

use super::graph_helpers::find_next_node;
use super::helpers::email_port;
use super::node_config::effective_workspace;
use super::parsing::{parse_attachment_paths, parse_email_list};
use super::NodeStepOutcome;
use crate::email::{ImapConfig, OutboundEmail, SmtpConfig};
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use crate::secrets::expand_env_vars;
use std::collections::HashMap;
use std::path::Path;

/// The node and what it needs to know of the run.
struct EmailStep<'a> {
    run_id: &'a str,
    node: &'a GraphNode,
    workspace: String,
}

pub(super) async fn run_email_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let step = EmailStep {
        run_id,
        node,
        workspace: effective_workspace(graph, node_map, node, ctx),
    };
    let done = match node.text("action", "send").to_ascii_lowercase().as_str() {
        "fetch" => step.fetch(ctx).await,
        "draft" => step.draft(ctx).await,
        "send" => step.send(ctx).await,
        other => Err(format!(
            "Unsupported email action: '{other}' (use fetch, send or draft)."
        )),
    };
    match done {
        Ok((output, note)) => {
            ctx.node_outputs.insert(node.id.clone(), output.clone());
            ctx.node_outputs
                .insert(node.data.title.clone(), output.clone());
            ctx.last.email.output = output;
            log(ctx.iteration, LogStreamKind::System, note);
            NodeStepOutcome::Continue("ok".to_string())
        }
        Err(msg) => {
            ctx.last.email.output = msg.clone();
            ctx.last.stderr = msg.clone();
            log(ctx.iteration, LogStreamKind::Stderr, msg.clone());
            if find_next_node(&graph.edges, &node.id, "error").is_some() {
                NodeStepOutcome::Continue("error".to_string())
            } else {
                NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg)
            }
        }
    }
}

/// The step's output and what the log says about it.
type Done = Result<(String, String), String>;

impl EmailStep<'_> {
    /// A setting that may name an environment variable.
    fn env_setting(&self, key: &str) -> String {
        expand_env_vars(&self.node.text(key, "")).trim().to_string()
    }

    /// A setting that may name an environment variable, with the run's `{{variables}}`.
    fn written(&self, key: &str, ctx: &ExecutionContext) -> String {
        ctx.render_template(&expand_env_vars(&self.node.text(key, "")))
    }

    fn imap(&self) -> Result<ImapConfig, String> {
        Ok(ImapConfig {
            host: self.env_setting("imapHost"),
            port: email_port(self.node, "imapPort", 993)?,
            tls: self.node.flag("imapTls", true),
            username: self.env_setting("imapUser"),
            // A password may start or end with a space.
            password: expand_env_vars(&self.node.text("imapPassword", "")),
            connection: self.node.trimmed("connection", ""),
        })
    }

    fn smtp(&self) -> Result<SmtpConfig, String> {
        Ok(SmtpConfig {
            host: self.env_setting("smtpHost"),
            port: email_port(self.node, "smtpPort", 587)?,
            tls_mode: self.node.text("smtpTlsMode", "starttls"),
            username: self.env_setting("smtpUser"),
            password: expand_env_vars(&self.node.text("smtpPassword", "")),
            connection: self.node.trimmed("connection", ""),
        })
    }

    async fn fetch(&self, ctx: &mut ExecutionContext) -> Done {
        let imap = self.imap()?;
        let mailbox = self.node.text("mailbox", "INBOX");
        let workspace = Path::new(&self.workspace);
        let messages = crate::email::fetch_imap_messages(
            &imap,
            crate::email::ImapFetch {
                mailbox: &mailbox,
                search_query: &ctx.render_template(&self.node.text("searchQuery", "UNSEEN")),
                max_messages: self.node.number("maxMessages", 10) as usize,
                mark_seen: self.node.flag("markSeen", false),
                attachment_dir: &workspace.join(".loors").join("email").join(self.run_id),
                workspace_root: workspace,
            },
            None,
            |_, _| true,
        )
        .await?;
        let email = &mut ctx.last.email;
        email.from.clear();
        email.subject.clear();
        email.message_id.clear();
        email.attachments = "[]".into();
        if let Some(first) = messages.first() {
            email.from.clone_from(&first.from);
            email.subject.clone_from(&first.subject);
            email.message_id.clone_from(&first.message_id);
            email.attachments =
                serde_json::to_string(&first.attachments).unwrap_or_else(|_| "[]".into());
        }
        Ok((
            serde_json::to_string(&messages).unwrap_or_else(|_| "[]".into()),
            format!(
                "Email Fetch: {} message(s) read from '{mailbox}'.",
                messages.len()
            ),
        ))
    }

    /// The message a draft or a sending step writes, and its text as it travels.
    fn message(&self, ctx: &ExecutionContext) -> Result<(OutboundEmail, Vec<u8>), String> {
        let from = self.written("from", ctx).trim().to_string();
        let account = self
            .node
            .text("smtpUser", &self.node.text("imapUser", "loors@localhost"));
        let in_reply_to = ctx.render_template(&self.node.text("inReplyTo", ""));
        let in_reply_to = Some(in_reply_to.trim().to_string()).filter(|id| !id.is_empty());
        let attachments = ctx.render_template(&self.node.text("attachmentsTemplate", ""));
        let message = OutboundEmail {
            from: if from.is_empty() {
                expand_env_vars(&account)
            } else {
                from
            },
            to: parse_email_list(&self.written("to", ctx)),
            cc: parse_email_list(&self.written("cc", ctx)),
            subject: ctx.render_template(&self.node.text("subject", "(no subject)")),
            body: ctx.render_template(&self.node.text("bodyTemplate", "{{agent_output}}")),
            html: self.node.flag("html", false),
            in_reply_to,
            attachment_paths: parse_attachment_paths(&attachments, &self.workspace)?,
        };
        let raw = crate::email::build_rfc5322_email(&message)?;
        Ok((message, raw))
    }

    async fn send(&self, ctx: &ExecutionContext) -> Done {
        let (message, raw) = self.message(ctx)?;
        let answer = crate::email::send_smtp_email(&self.smtp()?, &message, &raw).await?;
        let output = serde_json::json!({
            "status": "sent",
            "to": message.to,
            "subject": message.subject,
            "attachments": message.attachment_paths.len(),
            "server": answer,
        });
        Ok((
            output.to_string(),
            format!("Email sent to {}", message.to.join(", ")),
        ))
    }

    /// Leaves the message in the mailbox's drafts, in a file of the workspace, or in both.
    async fn draft(&self, ctx: &ExecutionContext) -> Done {
        let (message, raw) = self.message(ctx)?;
        let mailbox = self.node.text("draftsMailbox", "Drafts");
        let in_mailbox = !self.env_setting("imapHost").is_empty();
        let path = self
            .node
            .text("emlPath", "")
            .replace("{{run_id}}", self.run_id);
        let path = Some(ctx.render_template(&path).trim().to_string()).filter(|p| !p.is_empty());
        if !in_mailbox && path.is_none() {
            return Err(
                "Draft mode requires configuring IMAP (Drafts) or an .eml path in the workspace."
                    .into(),
            );
        }
        if let Some(path) = &path {
            let target = crate::tools::resolve_safe_path(&self.workspace, path)?;
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&target, &raw)
                .map_err(|e| format!("Could not save the .eml draft: {e}"))?;
        }
        if in_mailbox {
            crate::email::append_imap_draft(&self.imap()?, &mailbox, &raw).await?;
        }
        let output = serde_json::json!({
            "status": "draft",
            "to": message.to,
            "subject": message.subject,
            "mailbox": mailbox,
            "eml_path": path,
        });
        Ok((
            output.to_string(),
            format!("Draft saved (mailbox='{mailbox}', eml={path:?})."),
        ))
    }
}
