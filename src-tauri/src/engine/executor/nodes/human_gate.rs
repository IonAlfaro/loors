//! The `human_gate` node: stops the run until a person answers, in the app or by message.

use crate::engine::executor::helpers::gate_email_config;
use crate::engine::executor::run_state::{EventEmitter, OpenGates};
use crate::engine::executor::workspace::capture_git_diff;
use crate::engine::executor::NodeStepOutcome;
use crate::engine::gate_audit::{self, GateAuditEntry};
use crate::engine::gate_channels::{self, EmailGateConfig, LinkPlan, TelegramGateConfig};
use crate::engine::gate_form;
use crate::engine::gate_sla::{self, GateSla, SlaStage};
use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, HumanDecision, LogStreamKind, NodeStatusKind,
    RunOutcomeKind,
};
use crate::runstore::GateRow;
use crate::secrets::expand_env_vars;
use crate::text::truncate;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

/// How often a waiting gate looks at its clocks and at the stop button.
const TICK: Duration = Duration::from_millis(250);
/// Every how many ticks it looks for a decision taken through the history.
const TICKS_PER_HISTORY_CHECK: u32 = 8;

pub(in crate::engine::executor) async fn run_human_gate_node(
    run_id: &str,
    node: &GraphNode,
    open_gates: &OpenGates,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let message = ctx.render_template(&node.text(
        "message",
        "Review the changes and decide whether to approve or request another iteration.",
    ));
    let preview = content_to_review(node, ctx).await;
    let settings = match GateSettings::read(node, ctx) {
        Ok(settings) => settings,
        Err(err) => {
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Human Gate: {err}"))
        }
    };
    let gate = Gate::open(run_id, node, ctx.iteration, message, preview, settings);
    let view = GateView {
        gate: &gate,
        open_gates,
        emit,
        log,
    };
    if gate.settings.form_replaces_channels {
        view.say(
            LogStreamKind::System,
            "Human Gate with a form: it is answered in the panel; Telegram and email are not used.",
        );
    }

    let earlier_decision = gate.stored.as_ref().and_then(decision_in);
    let (tx, rx) = oneshot::channel::<HumanDecision>();
    if earlier_decision.is_none() {
        if let Ok(mut open) = open_gates.lock() {
            open.insert(gate.request_id.clone(), tx);
        }
    }
    gate.describe_in(ctx);
    let answer = match earlier_decision {
        Some(decision) => {
            view.show_paused();
            Ok(decision)
        }
        None => {
            view.show_paused();
            view.show_waiting();
            view.notify_email().await;
            view.notify_telegram().await;
            let answer = view.wait(rx, cancel).await;
            view.stop_waiting();
            answer
        }
    };
    let result = GateResult::new(&gate, answer);
    result.store(&gate, ctx);
    result.audit(&gate);
    view.go_on(result.answer, ctx)
}

/// What the reviewer sees: the node's own preview, or the pending changes in Git, or, when there
/// are none, the agent's last answer.
async fn content_to_review(node: &GraphNode, ctx: &mut ExecutionContext) -> String {
    let template = node.text("previewTemplate", "");
    if !template.trim().is_empty() {
        return ctx.render_template(&template);
    }
    let diff = capture_git_diff(&ctx.workspace).await;
    ctx.last.git_diff = diff.clone();
    if diff.trim().is_empty() && !ctx.last.agent_output.trim().is_empty() {
        return ctx.last.agent_output.clone();
    }
    diff
}

struct GateSettings {
    timeout_mins: u64,
    form_schema: Option<Value>,
    form_initial: Option<Value>,
    four_eyes: bool,
    sla: GateSla,
    telegram: Option<TelegramGateConfig>,
    email: Option<EmailGateConfig>,
    /// Who gets the service level notices; a gate with a form sends them too.
    sla_email: Option<EmailGateConfig>,
    /// Channels were set up, but a form can only be answered in the panel.
    form_replaces_channels: bool,
    link_base: String,
}

impl GateSettings {
    fn read(node: &GraphNode, ctx: &ExecutionContext) -> Result<Self, String> {
        let expanded = |key: &str| expand_env_vars(&node.text(key, ""));
        let form_schema = gate_form::parse_schema(&node.text("formSchema", ""))?;
        let form_initial = form_schema.as_ref().and_then(|_| {
            gate_form::parse_initial(&ctx.render_template(&node.text("formDefaults", "")))
        });
        let sla = GateSla::from_config(|key| node.setting(key).and_then(Value::as_f64), expanded)?;
        let telegram = TelegramGateConfig::from_values(
            &expanded("telegramBotToken"),
            &expanded("telegramChatId"),
            node.flag("includeDiffInMessage", false),
        );
        let email = gate_email_config(node);
        let sla_email = email.clone();
        // Chat and email replies carry no form data.
        let form_replaces_channels =
            form_schema.is_some() && (telegram.is_some() || email.is_some());
        let link_base = match expanded("approvalLinkBaseUrl").trim() {
            "" => std::env::var("LOORS_PUBLIC_URL").unwrap_or_default(),
            configured => configured.to_string(),
        };
        Ok(Self {
            timeout_mins: node.number("timeoutMinutes", 0),
            form_schema,
            form_initial,
            four_eyes: node.flag("fourEyes", false),
            sla,
            telegram: telegram.filter(|_| !form_replaces_channels),
            email: email.filter(|_| !form_replaces_channels),
            sla_email,
            form_replaces_channels,
            link_base: link_base.trim().to_string(),
        })
    }

    fn channels(&self) -> Vec<String> {
        let telegram = self.telegram.as_ref().map(|_| "telegram".to_string());
        let email = self.email.as_ref().map(|_| "email".to_string());
        telegram.into_iter().chain(email).collect()
    }

    fn recipients(&self) -> String {
        let emails = self.email.iter().flat_map(|c| c.to.iter().cloned());
        let chats = self
            .telegram
            .iter()
            .flat_map(|c| c.chat_ids.iter().map(|id| format!("telegram:{id}")));
        emails.chain(chats).collect::<Vec<_>>().join(", ")
    }
}

/// A gate that has been opened, stored when the run history is available.
struct Gate<'a> {
    run_id: &'a str,
    node: &'a GraphNode,
    iter: u32,
    message: String,
    preview: String,
    settings: GateSettings,
    request_id: String,
    stored: Option<GateRow>,
    deadline_ms: Option<u64>,
}

impl<'a> Gate<'a> {
    /// The gate is stored before anybody is told about it. After a restart the same node of
    /// the same run finds its gate again: same request id, same absolute deadline, and the
    /// decision if one was made while the process was down.
    fn open(
        run_id: &'a str,
        node: &'a GraphNode,
        iter: u32,
        message: String,
        preview: String,
        settings: GateSettings,
    ) -> Self {
        let fresh_id = crate::random_token::generate_random_token();
        let timeout = (settings.timeout_mins > 0).then_some(settings.timeout_mins);
        let timeout_ms = timeout.map(|mins| mins.saturating_mul(60_000));
        let stored = crate::runstore::gate_open(&crate::runstore::NewGate {
            request_id: fresh_id.clone(),
            run_id: run_id.to_string(),
            node_id: node.id.clone(),
            node_title: node.data.title.clone(),
            iteration: iter,
            message: message.clone(),
            preview: preview.clone(),
            channels: settings.channels(),
            timeout_ms,
            form_schema: settings.form_schema.clone(),
            form_initial: settings.form_initial.clone(),
            four_eyes: settings.four_eyes,
            // With a working calendar the expiry is counted in working time too.
            deadline_ms: settings
                .sla
                .calendar
                .as_ref()
                .zip(timeout)
                .map(|(c, mins)| c.add_working_seconds(now_ms(), mins.saturating_mul(60))),
        })
        .and_then(|opened| {
            opened
                .map_err(|err| log::error!("Human Gate could not be stored durably: {err}"))
                .ok()
        });
        let deadline_ms = match &stored {
            Some(row) => row.deadline_ms,
            None => timeout_ms.map(|ms| now_ms().saturating_add(ms)),
        };
        Self {
            run_id,
            node,
            iter,
            message,
            preview,
            settings,
            request_id: stored
                .as_ref()
                .map_or(fresh_id, |row| row.request_id.clone()),
            stored,
            deadline_ms,
        }
    }

    fn form_schema(&self) -> Option<Value> {
        let stored = self.stored.as_ref().and_then(|g| g.form_schema.clone());
        stored.or_else(|| self.settings.form_schema.clone())
    }

    fn form_initial(&self) -> Option<Value> {
        let stored = self.stored.as_ref().and_then(|g| g.form_initial.clone());
        stored.or_else(|| self.settings.form_initial.clone())
    }

    /// Approval links need this server's public address and a signing secret, and a gate
    /// without a form (a form can only be filled in in the panel).
    fn links(&self) -> Option<LinkPlan> {
        let possible = self.settings.form_schema.is_none()
            && !self.settings.link_base.is_empty()
            && crate::engine::approval_links::secret().is_some();
        possible.then(|| LinkPlan {
            base_url: self.settings.link_base.clone(),
            expires_ms: self
                .deadline_ms
                .unwrap_or_else(|| now_ms().saturating_add(24 * 3_600_000)),
        })
    }

    /// Variables for the nodes that follow ({{gate_code}}, {{gate_decided_by}}...): a
    /// database node can log what was sent, to whom, with which code and the outcome.
    fn describe_in(&self, ctx: &mut ExecutionContext) {
        ctx.last.gate.code = gate_channels::short_code(&self.request_id);
        ctx.last.gate.request_id = self.request_id.clone();
        ctx.last.gate.sent_at = gate_audit::iso_utc(now_ms() / 1000);
        ctx.last.gate.recipients = self.settings.recipients();
        ctx.last.gate.outcome = "pending".to_string();
        ctx.last.gate.channel.clear();
        ctx.last.gate.decided_by.clear();
        ctx.last.gate.feedback.clear();
        ctx.last.gate.data.clear();
        ctx.last.gate.diff.clear();
    }

    fn audit_entry<'e>(&'e self, outcome: &'e str) -> GateAuditEntry<'e> {
        GateAuditEntry {
            run_id: self.run_id,
            node_id: &self.node.id,
            node_title: &self.node.data.title,
            iteration: self.iter,
            request_id: &self.request_id,
            outcome,
            channel: None,
            decided_by: None,
            feedback: None,
            message: &self.message,
            preview: &self.preview,
            data: None,
            diff: None,
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The decision kept in the history, if there is one.
fn decision_in(row: &GateRow) -> Option<HumanDecision> {
    if row.status != "decided" {
        return None;
    }
    Some(HumanDecision {
        request_id: row.request_id.clone(),
        approved: row.approved?,
        feedback: row.feedback.clone(),
        channel: row.channel.clone(),
        decided_by: row.decided_by.clone(),
        data: row.form_data.clone(),
    })
}

/// Why a gate ended without a decision.
#[derive(Clone, Copy)]
enum NoDecision {
    Expired,
    Cancelled,
}

/// A gate and the places where it shows itself.
struct GateView<'a, L: Fn(u32, LogStreamKind, String)> {
    gate: &'a Gate<'a>,
    open_gates: &'a OpenGates,
    emit: &'a EventEmitter,
    log: &'a L,
}

impl<L: Fn(u32, LogStreamKind, String)> GateView<'_, L> {
    fn say(&self, stream: LogStreamKind, text: impl Into<String>) {
        (self.log)(self.gate.iter, stream, text.into());
    }

    fn show_paused(&self) {
        let gate = self.gate;
        (self.emit)(EngineEvent::NodeStatus {
            run_id: gate.run_id.to_string(),
            node_id: gate.node.id.clone(),
            status: NodeStatusKind::Paused,
            iteration: gate.iter,
            message: Some(gate.message.clone()),
        });
        self.say(
            LogStreamKind::System,
            format!("Human Gate paused: {}", gate.message),
        );
    }

    fn show_waiting(&self) {
        let gate = self.gate;
        (self.emit)(EngineEvent::HumanGateWaiting {
            request_id: gate.request_id.clone(),
            run_id: gate.run_id.to_string(),
            node_id: gate.node.id.clone(),
            node_title: gate.node.data.title.clone(),
            iteration: gate.iter,
            message: gate.message.clone(),
            git_diff: gate.preview.clone(),
            external_channels: gate.settings.channels(),
            form_schema: gate.form_schema(),
            form_initial: gate.form_initial(),
            four_eyes: gate.settings.four_eyes,
        });
    }

    async fn notify_email(&self) {
        let gate = self.gate;
        let Some(config) = &gate.settings.email else {
            return;
        };
        let sent = gate_channels::notify_email(
            config,
            self.open_gates.clone(),
            gate_channels::GateNotice {
                request_id: &gate.request_id,
                title: &gate.node.data.title,
                message: &gate.message,
                links: gate.links().as_ref(),
            },
            gate.iter,
            &gate.preview,
        )
        .await;
        self.say_notified(
            sent,
            &format!("Email sent to {}", config.to.join(", ")),
            "email",
        );
    }

    async fn notify_telegram(&self) {
        let gate = self.gate;
        let Some(config) = &gate.settings.telegram else {
            return;
        };
        let sent = gate_channels::notify_telegram(
            config,
            self.open_gates.clone(),
            &gate.request_id,
            &gate.node.data.title,
            gate.iter,
            &gate.message,
            &gate.preview,
        )
        .await;
        self.say_notified(sent, "Notice sent to Telegram", "Telegram");
    }

    fn say_notified(&self, sent: Result<String, String>, done: &str, channel: &str) {
        match sent {
            Ok(code) => self.say(
                LogStreamKind::System,
                format!("{done}. Waiting for the reply «approve {code}» or «reject {code}»."),
            ),
            Err(err) => self.say(
                LogStreamKind::Stderr,
                format!("Could not notify by {channel}: {err}. The gate keeps waiting for another reply or for expiry."),
            ),
        }
    }

    /// Waits for a decision, whichever way it comes, and sends the service level notices.
    async fn wait(
        &self,
        mut answer: oneshot::Receiver<HumanDecision>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<HumanDecision, NoDecision> {
        let gate = self.gate;
        // Waiting itself uses the runtime clock; only the stored deadline is wall-clock time.
        let deadline = gate.deadline_ms.map(|at| {
            tokio::time::Instant::now() + Duration::from_millis(at.saturating_sub(now_ms()))
        });
        let mut notices = SlaNotices::new(gate);
        let mut ticks: u32 = 0;
        loop {
            tokio::select! {
                decision = &mut answer => return decision.map_err(|_| NoDecision::Cancelled),
                _ = tokio::time::sleep(TICK) => {}
            }
            if cancel.load(Ordering::SeqCst) {
                return Err(NoDecision::Cancelled);
            }
            if deadline.is_some_and(|at| tokio::time::Instant::now() >= at) {
                return Err(NoDecision::Expired);
            }
            if let Some(stage) = notices.due() {
                self.send_sla_notice(stage, notices.created_ms).await;
            }
            // An answer can also arrive through the history (another process, or the
            // API while this run was not the one holding the gate).
            ticks = ticks.wrapping_add(1);
            if ticks.is_multiple_of(TICKS_PER_HISTORY_CHECK) {
                let row = crate::runstore::with_current(|store| store.get_gate(&gate.request_id));
                if let Some(decision) = row
                    .and_then(Result::ok)
                    .flatten()
                    .as_ref()
                    .and_then(decision_in)
                {
                    return Ok(decision);
                }
            }
        }
    }

    async fn send_sla_notice(&self, stage: SlaStage, created_ms: u64) {
        let gate = self.gate;
        // Only the process that records the stage sends the notice.
        if !crate::runstore::gate_sla_mark(&gate.request_id, stage.name()) {
            return;
        }
        let escalated = stage == SlaStage::Escalated;
        let waited_mins = now_ms().saturating_sub(created_ms) / 60_000;
        (self.emit)(EngineEvent::HumanGateSla {
            request_id: gate.request_id.clone(),
            run_id: gate.run_id.to_string(),
            node_id: gate.node.id.clone(),
            node_title: gate.node.data.title.clone(),
            stage: stage.name().to_string(),
            message: gate.message.clone(),
        });
        self.say(
            LogStreamKind::System,
            format!(
                "Human Gate {}: has been waiting {waited_mins} min for a decision.",
                if escalated { "escalated" } else { "reminder" },
            ),
        );
        gate_audit::record(&gate.audit_entry(stage.name()));
        let Some(config) = &gate.settings.sla_email else {
            return;
        };
        let escalate_to = &gate.settings.sla.escalate_to;
        let to = if escalated && !escalate_to.is_empty() {
            escalate_to.clone()
        } else {
            config.to.clone()
        };
        let sent = gate_channels::notify_sla_email(
            config,
            to,
            gate_channels::GateNotice {
                request_id: &gate.request_id,
                title: &gate.node.data.title,
                message: &gate.message,
                links: gate.links().as_ref(),
            },
            escalated,
            waited_mins,
        )
        .await;
        if let Err(err) = sent {
            self.say(
                LogStreamKind::Stderr,
                format!("Could not send the SLA notice by email: {err}"),
            );
        }
    }

    fn stop_waiting(&self) {
        if let Ok(mut open) = self.open_gates.lock() {
            open.remove(&self.gate.request_id);
        }
        (self.emit)(EngineEvent::HumanGateResolved {
            request_id: self.gate.request_id.clone(),
            run_id: self.gate.run_id.to_string(),
        });
    }

    /// Sends the run through the port of the decision.
    fn go_on(
        &self,
        answer: Result<HumanDecision, NoDecision>,
        ctx: &mut ExecutionContext,
    ) -> NodeStepOutcome {
        let decision = match answer {
            Ok(decision) => decision,
            Err(end) => {
                let summary = match end {
                    NoDecision::Expired => "Human Gate approval expired",
                    NoDecision::Cancelled => "Human Gate cancelled.",
                };
                return NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, summary.into());
            }
        };
        let who = decision.decided_by.as_deref().unwrap_or("unknown");
        if decision.approved {
            self.say(
                LogStreamKind::System,
                format!("Human Gate: APPROVED by {who}."),
            );
            return NodeStepOutcome::Continue("approved".to_string());
        }
        let feedback = decision
            .feedback
            .as_deref()
            .unwrap_or("The user requested adjustments to the changes.");
        ctx.current_prompt = format!(
            "Human feedback (iteration {}):\n{feedback}\n\nOriginal goal:\n{}",
            self.gate.iter, ctx.initial_prompt
        );
        self.say(
            LogStreamKind::System,
            format!(
                "Human Gate: REJECTED by {who} with feedback -> {}",
                truncate(feedback, 180)
            ),
        );
        NodeStepOutcome::Continue("rejected".to_string())
    }
}

/// Service levels are measured from when the gate was first opened, so a restart
/// neither repeats a notice that went out nor forgets one that is overdue.
struct SlaNotices {
    created_ms: u64,
    remind_at: Option<u64>,
    escalate_at: Option<u64>,
    reminded: bool,
    escalated: bool,
}

impl SlaNotices {
    fn new(gate: &Gate<'_>) -> Self {
        let stored = gate.stored.as_ref();
        let created_ms = stored.map_or_else(now_ms, |row| row.created_ms);
        Self {
            created_ms,
            remind_at: gate.settings.sla.remind_at(created_ms),
            escalate_at: gate.settings.sla.escalate_at(created_ms),
            reminded: stored.is_some_and(|row| row.reminded_ms.is_some()),
            escalated: stored.is_some_and(|row| row.escalated_ms.is_some()),
        }
    }

    /// The notice to send now, each one once.
    fn due(&mut self) -> Option<SlaStage> {
        let stage = gate_sla::due_stage(
            now_ms(),
            self.remind_at,
            self.escalate_at,
            self.reminded,
            self.escalated,
        )?;
        self.reminded = true;
        self.escalated |= stage == SlaStage::Escalated;
        Some(stage)
    }
}

/// How the gate ended, with what the reviewer submitted and how it differs from the pre-filled
/// values (approvals only).
struct GateResult {
    answer: Result<HumanDecision, NoDecision>,
    data: Option<String>,
    diff: Option<String>,
}

impl GateResult {
    fn new(gate: &Gate<'_>, answer: Result<HumanDecision, NoDecision>) -> Self {
        let submitted = answer.as_ref().ok().filter(|decision| decision.approved);
        let data = submitted.and_then(|decision| decision.data.as_ref());
        Self {
            data: data.map(Value::to_string),
            diff: data.map(|data| gate_form::diff(gate.form_initial().as_ref(), data).to_string()),
            answer,
        }
    }

    fn name(&self) -> &'static str {
        match &self.answer {
            Err(NoDecision::Expired) => "expired",
            Err(NoDecision::Cancelled) => "cancelled",
            Ok(decision) if decision.approved => "approved",
            Ok(_) => "rejected",
        }
    }

    fn store(&self, gate: &Gate<'_>, ctx: &mut ExecutionContext) {
        ctx.last.gate.outcome = self.name().to_string();
        if let Ok(decision) = &self.answer {
            crate::runstore::gate_decide(
                &gate.request_id,
                decision.approved,
                decision.feedback.as_deref(),
                decision.channel.as_deref(),
                decision.decided_by.as_deref(),
                decision.data.as_ref(),
            );
            ctx.last.gate.channel = decision.channel.clone().unwrap_or_default();
            ctx.last.gate.decided_by = decision.decided_by.clone().unwrap_or_default();
            ctx.last.gate.feedback = decision.feedback.clone().unwrap_or_default();
            ctx.last.gate.data = self.data.clone().unwrap_or_default();
            ctx.last.gate.diff = self.diff.clone().unwrap_or_default();
        }
        crate::runstore::gate_close(&gate.request_id, self.name());
    }

    fn audit(&self, gate: &Gate<'_>) {
        let decision = self.answer.as_ref().ok();
        gate_audit::record(&GateAuditEntry {
            channel: decision.and_then(|d| d.channel.as_deref()),
            decided_by: decision.and_then(|d| d.decided_by.as_deref()),
            feedback: decision.and_then(|d| d.feedback.as_deref()),
            data: self.data.as_deref(),
            diff: self.diff.as_deref(),
            ..gate.audit_entry(self.name())
        });
    }
}
