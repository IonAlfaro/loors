use super::*;

// Structured plans are validated independently of model output.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum PlanTaskStatus {
    Pending,
    InProgress,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PlanTask {
    pub(super) id: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) depends_on: Vec<String>,
    pub(super) acceptance: Vec<String>,
    pub(super) status: PlanTaskStatus,
    #[serde(default)]
    pub(super) evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ExecutionPlan {
    pub(super) tasks: Vec<PlanTask>,
}

impl ExecutionPlan {
    pub(super) fn from_update(args: &Value, previous: Option<&Self>) -> Result<Self, String> {
        let Some(previous) = previous else {
            // Make the model think of real criteria; name the offending tasks so one retry fixes it.
            if let Some(tasks) = args.get("tasks").and_then(Value::as_array) {
                let missing: Vec<String> = tasks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        !t.get("acceptance")
                            .and_then(Value::as_array)
                            .is_some_and(|a| {
                                a.iter()
                                    .any(|c| c.as_str().is_some_and(|c| !c.trim().is_empty()))
                            })
                    })
                    .map(|(i, t)| {
                        t.get("id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("#{}", i + 1))
                    })
                    .collect();
                if !missing.is_empty() {
                    return Err(format!(
                        "Every task needs `acceptance`: a non-empty array of observable criteria saying what proves it done; missing or empty on: {}. Decide the criteria and resend the full plan, e.g. {{\"tasks\":[{{\"id\":\"a\",\"title\":\"...\",\"acceptance\":[\"what proves it done\"],\"status\":\"in_progress\"}}]}}.",
                        missing.join(", ")
                    ));
                }
            }
            return serde_json::from_value(args.clone()).map_err(|err| err.to_string());
        };
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct PlanUpdatePayload {
            tasks: Vec<TaskPatch>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct TaskPatch {
            id: String,
            title: Option<String>,
            depends_on: Option<Vec<String>>,
            acceptance: Option<Vec<String>>,
            status: PlanTaskStatus,
            evidence: Option<Vec<String>>,
        }
        let payload: PlanUpdatePayload = serde_json::from_value(args.clone())
            .map_err(|err| format!("Invalid status update: {err}"))?;
        if payload.tasks.is_empty() {
            return Err("A plan update must contain at least one task.".into());
        }
        let mut plan = previous.clone();
        let mut seen = HashSet::new();
        for patch in payload.tasks {
            if !seen.insert(patch.id.clone()) {
                return Err(format!("Duplicate task {}.", patch.id));
            }
            if let Some(existing) = plan.tasks.iter_mut().find(|t| t.id == patch.id) {
                if patch
                    .title
                    .as_ref()
                    .is_some_and(|title| title != &existing.title)
                    || patch
                        .depends_on
                        .as_ref()
                        .is_some_and(|deps| deps != &existing.depends_on)
                    || patch
                        .acceptance
                        .as_ref()
                        .is_some_and(|acc| acc != &existing.acceptance)
                {
                    return Err(format!(
                        "Task {} scope and acceptance criteria are immutable; add a follow-up task instead.",
                        patch.id
                    ));
                }
                existing.status = patch.status;
                if let Some(evidence) = patch.evidence {
                    existing.evidence = evidence;
                }
            } else {
                let (Some(title), Some(acceptance)) = (patch.title, patch.acceptance) else {
                    return Err(format!(
                        "Unknown task {} (new tasks require title and acceptance).",
                        patch.id
                    ));
                };
                plan.tasks.push(PlanTask {
                    id: patch.id,
                    title,
                    depends_on: patch.depends_on.unwrap_or_default(),
                    acceptance,
                    status: patch.status,
                    evidence: patch.evidence.unwrap_or_default(),
                });
            }
        }
        Ok(plan)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.tasks.is_empty() || self.tasks.len() > 64 {
            return Err("A plan must contain 1 to 64 tasks.".into());
        }
        let mut ids = std::collections::HashSet::new();
        for task in &self.tasks {
            if task.id.trim().is_empty() || !ids.insert(task.id.as_str()) {
                return Err("Task IDs must be nonempty and unique.".into());
            }
            if task.title.trim().is_empty()
                || task.acceptance.is_empty()
                || task
                    .acceptance
                    .iter()
                    .any(|criterion| criterion.trim().is_empty())
            {
                return Err(format!(
                    "Task {} requires a title and acceptance criteria.",
                    task.id
                ));
            }
            if task.status == PlanTaskStatus::Done
                && !task.evidence.iter().any(|e| !e.trim().is_empty())
            {
                return Err(format!("Task {} requires completion evidence.", task.id));
            }
        }
        let mut visited = std::collections::HashSet::new();
        while visited.len() < self.tasks.len() {
            let before = visited.len();
            for task in &self.tasks {
                if task
                    .depends_on
                    .iter()
                    .all(|dep| visited.contains(dep.as_str()))
                {
                    visited.insert(task.id.as_str());
                }
            }
            if visited.len() == before {
                return Err("Plan contains cyclic or unknown dependencies.".into());
            }
        }
        for task in &self.tasks {
            if matches!(
                task.status,
                PlanTaskStatus::InProgress | PlanTaskStatus::Done
            ) && task.depends_on.iter().any(|dep| {
                !self
                    .tasks
                    .iter()
                    .any(|t| &t.id == dep && t.status == PlanTaskStatus::Done)
            }) {
                return Err(format!("Task {} has unfinished dependencies.", task.id));
            }
        }
        Ok(())
    }

    pub(super) fn validate_transition(&self, previous: &Self) -> Result<(), String> {
        for old in &previous.tasks {
            let new = self
                .tasks
                .iter()
                .find(|task| task.id == old.id)
                .ok_or_else(|| format!("Cannot remove active task {}.", old.id))?;
            // Existing task scope is immutable. Recovery may add follow-up tasks,
            // but must not weaken the original acceptance contract.
            if new.title != old.title
                || new.acceptance != old.acceptance
                || new.depends_on != old.depends_on
            {
                return Err(format!("Task {} scope and acceptance criteria are immutable; add a follow-up task instead.", old.id));
            }
            if old.status == PlanTaskStatus::Done
                && (new.status != old.status
                    || new.title != old.title
                    || new.depends_on != old.depends_on
                    || new.acceptance != old.acceptance
                    || new.evidence != old.evidence)
            {
                return Err(format!(
                    "Completed task {} is immutable; add a follow-up task.",
                    old.id
                ));
            }
            if old.status != new.status {
                let allowed = matches!(
                    (&old.status, &new.status),
                    (PlanTaskStatus::Pending, PlanTaskStatus::InProgress)
                        | (PlanTaskStatus::InProgress, PlanTaskStatus::Done)
                        | (PlanTaskStatus::InProgress, PlanTaskStatus::Failed)
                        | (PlanTaskStatus::Failed, PlanTaskStatus::Pending)
                );
                if !allowed {
                    return Err(format!("Invalid status transition for task {}.", old.id));
                }
                if new.status == PlanTaskStatus::InProgress
                    && new.depends_on.iter().any(|dep| {
                        !previous
                            .tasks
                            .iter()
                            .any(|t| &t.id == dep && t.status == PlanTaskStatus::Done)
                    })
                {
                    return Err(format!(
                        "Task {} dependencies must be completed in an earlier update.",
                        old.id
                    ));
                }
            }
        }
        for task in &self.tasks {
            if !previous.tasks.iter().any(|old| old.id == task.id)
                && task.status != PlanTaskStatus::Pending
            {
                return Err(format!("New task {} must start pending.", task.id));
            }
        }
        Ok(())
    }

    pub(super) fn next_ready(&self) -> Option<&PlanTask> {
        self.tasks.iter().find(|task| {
            task.status == PlanTaskStatus::Pending
                && task.depends_on.iter().all(|dep| {
                    self.tasks
                        .iter()
                        .any(|t| &t.id == dep && t.status == PlanTaskStatus::Done)
                })
        })
    }

    pub(super) fn is_complete(&self) -> bool {
        !self.tasks.is_empty()
            && self
                .tasks
                .iter()
                .all(|task| task.status == PlanTaskStatus::Done)
    }
}

#[derive(Default)]
pub(super) struct PlanUpdateFailures(usize);

impl PlanUpdateFailures {
    pub(super) fn observe(
        &mut self,
        status: &str,
        error: &str,
        limit: usize,
        verification: &TurnCommandVerification,
    ) -> Option<String> {
        if status != "error" {
            if status == "success" {
                self.0 = 0;
            }
            return None;
        }
        self.0 += 1;
        if self.0 < limit {
            return None;
        }
        let mut checks: Vec<_> = verification.passing_post_edit_commands.iter().collect();
        checks.sort();
        let mut summary = format!(
            "Execution plan update blocked: {}",
            truncate_chars(error, 600)
        );
        for check in checks {
            summary.push_str(&format!("\nPassed after editing: {check}"));
        }
        Some(summary)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnOutcome {
    Completed,
    NeedsInput,
    Blocked,
    Incomplete,
    /// The reply was delivered but the completion check could not judge it, and the turn made
    /// no changes that needed checking.
    Unverified,
    StepLimit,
    Cancelled,
    Error,
}

impl TurnOutcome {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NeedsInput => "needs_input",
            Self::Blocked => "blocked",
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
    Verifying,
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
    pub(super) fn verify_completion(&mut self) {
        self.phase = ExecutionPhase::Verifying;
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
mod execution_state_tests {
    use super::*;
    #[test]
    fn completion_verdict_requires_real_evidence_for_actions() {
        let ids = HashMap::from([("real-call".to_string(), "mutation")]);
        for (raw, expected) in [
            (
                r#"{"status":"answered","evidence_ids":[]}"#,
                Some(CompletionVerdict::Answered),
            ),
            (
                r#"{"status":"continue","evidence_ids":[]}"#,
                Some(CompletionVerdict::Continue),
            ),
            (
                r#"{"status":"needs_input","evidence_ids":[]}"#,
                Some(CompletionVerdict::NeedsInput),
            ),
            (
                r#"{"status":"blocked","evidence_ids":[]}"#,
                Some(CompletionVerdict::Blocked),
            ),
            (
                r#"{"status":"uncertain","evidence_ids":[]}"#,
                Some(CompletionVerdict::Uncertain),
            ),
            (
                r#"{"status":"completed_action","required_effects":["mutation"],"evidence_ids":["real-call"]}"#,
                Some(CompletionVerdict::CompletedAction),
            ),
            (
                r#"{"status":"completed_action","required_effects":["command"],"evidence_ids":["real-call"]}"#,
                None,
            ),
            (r#"{"status":"completed_action","evidence_ids":[]}"#, None),
            (
                r#"{"status":"completed_action","evidence_ids":["invented"]}"#,
                None,
            ),
            (
                r#"{"status":"answered","evidence_ids":["real-call"]}"#,
                None,
            ),
            (r#"{"status":"completed","evidence_ids":[]}"#, None),
            (
                r#"{"status":"answered","evidence_ids":[],"extra":true}"#,
                None,
            ),
            ("PASS", None),
            (
                "<think>check</think>\n{\"status\":\"answered\",\"evidence_ids\":[]}",
                Some(CompletionVerdict::Answered),
            ),
            (
                "Result: {\"status\":\"continue\",\"evidence_ids\":[]} done",
                Some(CompletionVerdict::Continue),
            ),
        ] {
            assert_eq!(parse_completion_review(raw, &ids), expected, "{raw}");
        }
    }

    #[test]
    fn an_unusable_review_says_why_and_a_reply_with_no_changes_is_only_unverified() {
        let ids = HashMap::new();
        assert!(parse_review_reason("PASS", &ids)
            .unwrap_err()
            .contains("valid JSON"));
        assert!(
            parse_review_reason(r#"{"status":"answered","evidence_ids":["x"]}"#, &ids)
                .unwrap_err()
                .contains("needs none")
        );
        assert_eq!(TurnOutcome::Unverified.as_str(), "unverified");
    }

    #[test]
    fn completion_review_does_not_depend_on_response_language() {
        let empty = HashMap::new();
        for candidate in [
            "Voy a buscar noticias.",
            "Je vais chercher des nouvelles.",
            "ニュースを検索します。",
            "Ich suche nach Nachrichten.",
        ] {
            let (data, ids) = completion_review_data(&[], candidate, None, 4000, None);
            assert_eq!(data["candidate_response"].as_str(), Some(candidate));
            assert_eq!(ids, empty);
        }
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
