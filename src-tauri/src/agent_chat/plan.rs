//! Plan mode: the to-do list, the plan waiting for approval and the phase a turn is in.

use super::types::{AgentTodoItem, AgentTurnState};
use crate::text::truncate;
use serde_json::{json, Value};

// A plan is the user's tool, not the harness's: Plan mode writes one for the user to approve,
// and an approved plan is carried out in the same free loop as any other request. The
// harness only keeps it, with the todo list, so an interrupted run can resume.

/// Version of the plan checkpoint saved on the session.
pub(super) const PLAN_CHECKPOINT_VERSION: u64 = 2;

/// The todo list in a tool call, read leniently: `items`, `tasks` or `steps`, each a string or
/// an object with a title (or description, name, task, content, step) and a status in any
/// common spelling. Models write lists in many shapes; refusing one only wastes a turn.
pub(super) fn parse_todo_items(args: &Value) -> Vec<AgentTodoItem> {
    let list = ["items", "tasks", "steps", "todos"]
        .iter()
        .find_map(|key| args.get(*key).and_then(Value::as_array));
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            let title = entry.as_str().map(str::to_owned).or_else(|| {
                ["title", "description", "name", "task", "content", "step"]
                    .iter()
                    .find_map(|key| entry.get(*key).and_then(Value::as_str))
                    .map(str::to_owned)
            })?;
            let title = title.trim().to_owned();
            if title.is_empty() {
                return None;
            }
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending")
                .trim()
                .to_ascii_lowercase()
                .replace(['-', ' '], "_");
            let status = match status.as_str() {
                "in_progress" | "inprogress" | "active" | "running" | "doing" | "started" => {
                    "in_progress"
                }
                "done" | "completed" | "complete" | "finished" | "success" => "done",
                "failed" | "blocked" | "error" | "cancelled" | "canceled" => "failed",
                _ => "pending",
            };
            Some(AgentTodoItem {
                title,
                status: status.into(),
            })
        })
        .collect()
}

/// The steps of a Markdown plan, when the model did not list them: its numbered lines.
pub(super) fn plan_steps_from_markdown(plan: &str) -> Vec<AgentTodoItem> {
    plan.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            let rest = line.get(digits..)?;
            if digits == 0 || !(rest.starts_with(". ") || rest.starts_with(") ")) {
                return None;
            }
            let title = rest[2..].replace("**", "");
            let title = title.trim();
            (!title.is_empty()).then(|| AgentTodoItem {
                title: truncate(title, 160),
                status: "pending".into(),
            })
        })
        .collect()
}

/// The todo item in progress, for the progress line.
pub(super) fn current_todo(state: &AgentTurnState) -> Option<String> {
    state.todo_items.lock().ok().and_then(|slot| {
        slot.as_ref()?
            .iter()
            .find(|item| item.status == "in_progress")
            .map(|item| item.title.clone())
    })
}

/// A plan saved on the session: `awaiting` while the user has not approved it.
pub(super) fn plan_checkpoint(
    workspace: &str,
    plan: &str,
    steps: &[AgentTodoItem],
    awaiting: bool,
    original_request_id: Option<&str>,
) -> Value {
    json!({
        "version": PLAN_CHECKPOINT_VERSION,
        "awaitingApproval": awaiting,
        "workspace": workspace,
        "originalRequestId": original_request_id,
        "plan": plan,
        "steps": steps,
    })
}

/// The plan of a saved checkpoint and its steps, if the checkpoint is one this version wrote
/// for this workspace.
pub(super) fn saved_plan(
    checkpoint: Option<&Value>,
    workspace: &str,
) -> Result<(String, Vec<AgentTodoItem>, bool), String> {
    let checkpoint = checkpoint.ok_or("There is no saved plan to continue.")?;
    if checkpoint.get("version").and_then(Value::as_u64) != Some(PLAN_CHECKPOINT_VERSION)
        || checkpoint.get("workspace").and_then(Value::as_str) != Some(workspace)
    {
        return Err("The saved plan belongs to another workspace or an older version.".into());
    }
    let plan = checkpoint
        .get("plan")
        .and_then(Value::as_str)
        .filter(|plan| !plan.trim().is_empty())
        .ok_or("The saved plan is empty.")?
        .to_owned();
    let steps = serde_json::from_value(checkpoint.get("steps").cloned().unwrap_or(json!([])))
        .map_err(|err| format!("Invalid saved plan steps: {err}"))?;
    let awaiting = checkpoint
        .get("awaitingApproval")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok((plan, steps, awaiting))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnOutcome {
    Completed,
    Incomplete,
    /// The work was delivered, but something it changed was left unchecked or still fails.
    Unverified,
    StepLimit,
    Cancelled,
    Error,
}

impl TurnOutcome {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Unverified => "unverified",
            Self::StepLimit => "step_limit",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExecutionPhase {
    Reasoning,
    ExecutingTools,
    Finished(TurnOutcome),
}

pub(super) struct ExecutionState {
    pub(super) phase: ExecutionPhase,
    pub(super) iterations: usize,
    pub(super) budget: usize,
}

impl ExecutionState {
    pub(super) fn new(budget: usize) -> Self {
        Self {
            phase: ExecutionPhase::Reasoning,
            iterations: 0,
            budget,
        }
    }
    pub(super) fn begin_iteration(&mut self) -> bool {
        if matches!(self.phase, ExecutionPhase::Finished(_)) {
            return false;
        }
        if self.iterations >= self.budget {
            self.finish(TurnOutcome::StepLimit);
            return false;
        }
        self.iterations += 1;
        self.phase = ExecutionPhase::Reasoning;
        true
    }
    pub(super) fn execute_tools(&mut self) {
        self.phase = ExecutionPhase::ExecutingTools;
    }
    pub(super) fn finish(&mut self, outcome: TurnOutcome) {
        self.phase = ExecutionPhase::Finished(outcome);
    }
    pub(super) fn outcome(&self) -> TurnOutcome {
        match self.phase {
            ExecutionPhase::Finished(outcome) => outcome,
            _ => TurnOutcome::StepLimit,
        }
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    fn pairs(items: Vec<AgentTodoItem>) -> Vec<(String, String)> {
        items.into_iter().map(|i| (i.title, i.status)).collect()
    }

    #[test]
    fn a_todo_list_is_read_in_any_common_shape() {
        let items = parse_todo_items(&json!({"tasks": [
            {"id": "a", "title": "Write the page", "status": "completed", "depends_on": ["zzz"]},
            {"description": "Check it", "status": "In Progress"},
            "Polish",
            {"title": "  "},
        ]}));
        assert_eq!(
            pairs(items),
            vec![
                ("Write the page".into(), "done".into()),
                ("Check it".into(), "in_progress".into()),
                ("Polish".into(), "pending".into()),
            ]
        );
        assert_eq!(
            parse_todo_items(&json!({"items": [{"title": "x", "status": "blocked"}]}))[0].status,
            "failed"
        );
        assert!(parse_todo_items(&json!({"tasks": []})).is_empty());
    }

    #[test]
    fn plan_steps_come_from_its_numbered_lines() {
        let plan = "## Goal\nA page.\n\n## Steps\n1. Write **index.html**\n2) Add the controls\n- a note\n10. Open it in a browser";
        assert_eq!(
            pairs(plan_steps_from_markdown(plan)),
            vec![
                ("Write index.html".into(), "pending".into()),
                ("Add the controls".into(), "pending".into()),
                ("Open it in a browser".into(), "pending".into()),
            ]
        );
    }

    #[test]
    fn a_saved_plan_is_read_back_only_for_its_workspace_and_version() {
        let steps = plan_steps_from_markdown("1. One\n2. Two");
        let saved = plan_checkpoint("/w", "1. One\n2. Two", &steps, true, Some("u1"));
        let (plan, read_steps, awaiting) = saved_plan(Some(&saved), "/w").unwrap();
        assert_eq!(plan, "1. One\n2. Two");
        assert_eq!(read_steps.len(), 2);
        assert!(awaiting);
        assert!(saved_plan(Some(&saved), "/other").is_err());
        assert!(saved_plan(
            Some(&json!({"version": 1, "workspace": "/w", "plan": "x"})),
            "/w"
        )
        .is_err());
        assert!(saved_plan(None, "/w").is_err());
    }

    #[test]
    fn budget_and_terminal_state() {
        let mut state = ExecutionState::new(1);
        assert!(state.begin_iteration());
        state.execute_tools();
        assert!(!state.begin_iteration());
        assert_eq!(state.outcome(), TurnOutcome::StepLimit);
        assert!(!state.begin_iteration());
    }
}
