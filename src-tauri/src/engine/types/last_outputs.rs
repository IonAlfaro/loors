//! What the last step of each kind left, which the next ones read as `{{variables}}`.
//!
//! A checkpoint keeps them flat, as `last_…` fields next to the rest of the context: the groups
//! exist only in the code, so checkpoints written before them still load.

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastOutputs {
    #[serde(rename = "last_exit_code")]
    pub exit_code: Option<i32>,
    #[serde(rename = "last_stdout")]
    pub stdout: String,
    #[serde(rename = "last_stderr")]
    pub stderr: String,
    #[serde(rename = "last_agent_output")]
    pub agent_output: String,
    /// What a step with no slot of its own printed or answered.
    #[serde(rename = "last_custom_output")]
    pub custom_output: String,
    #[serde(rename = "last_git_diff")]
    pub git_diff: String,
    #[serde(rename = "last_memory")]
    pub memory: String,
    /// What the knowledge search found.
    #[serde(rename = "last_rag_context")]
    pub rag_context: String,
    /// Why the last judge, evaluator or validator decided as it did.
    #[serde(rename = "last_judge_reason")]
    pub judge_reason: String,
    /// JSON of the last verifier verdict of this run (`verdict`, `score`, `diagnostics`...).
    #[serde(rename = "last_verdict")]
    pub verdict: String,
    #[serde(flatten)]
    pub http: HttpAnswer,
    #[serde(flatten)]
    pub db: DbAnswer,
    #[serde(flatten)]
    pub gate: GateAnswer,
    #[serde(flatten)]
    pub swarm: SwarmAnswer,
    #[serde(flatten)]
    pub dispatch: DispatchAnswer,
    #[serde(flatten)]
    pub email: EmailAnswer,
}

/// The last web request.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpAnswer {
    #[serde(rename = "last_http_response")]
    pub response: String,
    /// `None` when no answer came.
    #[serde(rename = "last_http_status")]
    pub status: Option<u16>,
}

/// The last database query.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbAnswer {
    /// Its rows as JSON, or its error.
    #[serde(rename = "last_db_result")]
    pub result: String,
    #[serde(rename = "last_db_row_count")]
    pub row_count: usize,
}

/// The last human gate: what was asked, to whom, and what they answered.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GateAnswer {
    /// The short code that names the request in a message.
    #[serde(rename = "last_gate_code")]
    pub code: String,
    #[serde(rename = "last_gate_request_id")]
    pub request_id: String,
    #[serde(rename = "last_gate_recipients")]
    pub recipients: String,
    #[serde(rename = "last_gate_sent_at")]
    pub sent_at: String,
    /// `pending` until someone answers.
    #[serde(rename = "last_gate_outcome")]
    pub outcome: String,
    #[serde(rename = "last_gate_channel")]
    pub channel: String,
    #[serde(rename = "last_gate_decided_by")]
    pub decided_by: String,
    #[serde(rename = "last_gate_feedback")]
    pub feedback: String,
    /// JSON the reviewer submitted in the gate's form.
    #[serde(rename = "last_gate_data")]
    pub data: String,
    /// What the reviewer changed from the pre-filled values.
    #[serde(rename = "last_gate_diff")]
    pub diff: String,
}

/// The last team of agents.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwarmAnswer {
    #[serde(rename = "last_swarm_output")]
    pub output: String,
    /// Every message its members posted.
    #[serde(rename = "last_swarm_board")]
    pub board: String,
}

/// The last choice of a router.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DispatchAnswer {
    #[serde(rename = "last_dispatch_route")]
    pub route: String,
    #[serde(rename = "last_dispatch_reason")]
    pub reason: String,
}

/// The last e-mail step, and the message it read or that started the run.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailAnswer {
    #[serde(rename = "last_email_output")]
    pub output: String,
    #[serde(rename = "last_email_from")]
    pub from: String,
    #[serde(rename = "last_email_subject")]
    pub subject: String,
    #[serde(rename = "last_email_message_id")]
    pub message_id: String,
    /// JSON array with the path of each file.
    #[serde(rename = "last_email_attachments")]
    pub attachments: String,
}

/// The element a `for_each` is on.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrentItem {
    #[serde(rename = "current_item")]
    pub value: String,
    /// Counted from 1.
    #[serde(rename = "current_item_index")]
    pub index: usize,
    #[serde(rename = "current_item_total")]
    pub total: usize,
}
