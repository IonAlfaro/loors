use super::*;

fn task(id: &str, deps: &[&str]) -> PlanTask {
    PlanTask {
        id: id.into(),
        title: id.into(),
        depends_on: deps.iter().map(|dep| (*dep).into()).collect(),
        acceptance: vec!["Verified result".into()],
        status: PlanTaskStatus::Pending,
        evidence: vec![],
    }
}

#[test]
fn repeated_plan_rejections_stop_with_current_verified_results() {
    let mut failures = PlanUpdateFailures::default();
    let mut verification = TurnCommandVerification::default();
    verification
        .passing_post_edit_commands
        .insert("node --test".into());
    assert!(failures
        .observe("error", "first", 2, &verification)
        .is_none());
    assert!(failures.observe("success", "", 2, &verification).is_none());
    assert!(failures
        .observe("error", "rejected", 2, &verification)
        .is_none());
    let summary = failures
        .observe("error", "scope changed", 2, &verification)
        .unwrap();
    assert!(summary.contains("scope changed"));
    assert!(summary.contains("Passed after editing: node --test"));
}

#[test]
fn status_only_completion_preserves_contract_after_rejected_rewrite() {
    let mut previous = ExecutionPlan {
        tasks: vec![task("fix", &[]), task("ship", &["fix"])],
    };
    previous.tasks[0].status = PlanTaskStatus::InProgress;
    let mut rewrite = previous.clone();
    rewrite.tasks[0].acceptance.clear();
    assert!(rewrite.validate_transition(&previous).is_err());
    let update = json!({"tasks":[{"id":"fix","status":"done","evidence":["tests passed"]}]});
    let next = ExecutionPlan::from_update(&update, Some(&previous)).unwrap();
    next.validate().unwrap();
    next.validate_transition(&previous).unwrap();
    assert_eq!(next.next_ready().unwrap().id, "ship");
    assert_eq!(next.tasks[0].acceptance, previous.tasks[0].acceptance);
    assert!(ExecutionPlan::from_update(&update, None).is_err());
    let bypass = json!({"tasks":[{"id":"ship","status":"in_progress","depends_on":[]}]});
    // The rewritten dependencies are ignored, so starting `ship` early still fails.
    let bypassed = ExecutionPlan::from_update(&bypass, Some(&previous)).unwrap();
    assert_eq!(bypassed.tasks[1].depends_on, vec!["fix".to_string()]);
    assert!(bypassed.validate().is_err());

    // Partial update echoing matching title (without acceptance) and adding a follow-up task succeeds.
    let mixed = json!({"tasks":[
        {"id":"fix","title":"fix","status":"done","evidence":["tests passed"]},
        {"id":"verify","title":"Verify edge case","depends_on":["fix"],"acceptance":["Edge case passes"],"status":"pending"}
    ]});
    let updated = ExecutionPlan::from_update(&mixed, Some(&previous)).unwrap();
    updated.validate().unwrap();
    updated.validate_transition(&previous).unwrap();
    assert_eq!(updated.tasks.len(), 3);
    assert_eq!(updated.next_ready().unwrap().id, "ship");
}

#[test]
fn reasoning_only_steps_down_and_respects_unset() {
    assert_eq!(step_down_reasoning(None, 2), None);
    assert_eq!(
        step_down_reasoning(Some("custom"), 1).as_deref(),
        Some("custom")
    );
    assert_eq!(
        step_down_reasoning(Some("high"), 0).as_deref(),
        Some("high")
    );
    assert_eq!(
        step_down_reasoning(Some("high"), 1).as_deref(),
        Some("medium")
    );
    assert_eq!(
        step_down_reasoning(Some("medium"), 5).as_deref(),
        Some("off")
    );
    assert_eq!(step_down_reasoning(Some("off"), 2).as_deref(), Some("off"));
}

#[test]
fn dependencies_control_execution_order() {
    let mut plan = ExecutionPlan {
        tasks: vec![task("b", &["a"]), task("a", &[])],
    };
    assert!(plan.validate().is_ok());
    assert_eq!(plan.next_ready().unwrap().id, "a");
    plan.tasks[0].status = PlanTaskStatus::InProgress;
    assert!(plan.validate().is_err());
    plan.tasks[0].status = PlanTaskStatus::Pending;
    plan.tasks[1].status = PlanTaskStatus::Done;
    plan.tasks[1].evidence.push("check passed".into());
    assert!(plan.validate().is_ok());
    assert_eq!(plan.next_ready().unwrap().id, "b");
    assert!(!plan.is_complete());
}

#[test]
fn rejects_invalid_graphs() {
    for tasks in [
        vec![],
        vec![task("a", &[]), task("a", &[])],
        vec![task("a", &["missing"])],
        vec![task("a", &["b"]), task("b", &["a"])],
        vec![task("a", &["a"])],
    ] {
        assert!(ExecutionPlan { tasks }.validate().is_err());
    }
}

#[test]
fn rejects_skipped_transitions_and_changed_completed_tasks() {
    let initial = ExecutionPlan {
        tasks: vec![task("a", &[])],
    };
    let mut next = initial.clone();
    next.tasks[0].status = PlanTaskStatus::Done;
    assert!(next.validate().is_err());
    next.tasks[0].evidence.push("check passed".into());
    assert!(next.validate_transition(&initial).is_err());
    let mut active = initial.clone();
    active.tasks[0].status = PlanTaskStatus::InProgress;
    assert!(active.validate_transition(&initial).is_ok());
    assert!(next.validate_transition(&active).is_ok());
    assert!(next.is_complete());
    let mut changed = next.clone();
    changed.tasks[0].acceptance.clear();
    assert!(changed.validate_transition(&next).is_err());
}

#[test]
fn existing_task_contract_cannot_be_weakened() {
    let original = ExecutionPlan {
        tasks: vec![task("a", &[]), task("b", &["a"])],
    };
    let mut changed = original.clone();
    changed.tasks[1].acceptance = vec!["Always pass".into()];
    assert!(changed.validate_transition(&original).is_err());
    changed = original.clone();
    changed.tasks[1].depends_on.clear();
    assert!(changed.validate_transition(&original).is_err());
    changed = original.clone();
    changed.tasks[0].title = "Different objective".into();
    assert!(changed.validate_transition(&original).is_err());
    changed = original.clone();
    changed.tasks.push(task("repair", &[]));
    assert!(changed.validate().is_ok());
    assert!(changed.validate_transition(&original).is_ok());
}

#[test]
fn modes_enforce_tool_boundaries() {
    assert!(!AgentWorkMode::Chat.allows_tool("read_file"));
    assert!(AgentWorkMode::Plan.allows_tool("read_file"));
    assert!(AgentWorkMode::Plan.allows_tool("set_execution_plan"));
    for name in ["write_file", "run_cmd", "browser_action", "mcp__example"] {
        assert!(!AgentWorkMode::Plan.allows_tool(name));
        assert!(AgentWorkMode::Agent.allows_tool(name));
    }
    assert!(AgentWorkMode::from_prompt("/plan feature").0 == AgentWorkMode::Plan);
    assert_eq!(AgentWorkMode::from_prompt("/plan feature").1, "feature");
    assert!(AgentWorkMode::from_prompt("/planet").0 == AgentWorkMode::Agent);
}

#[test]
fn a_sloppy_initial_plan_is_accepted_with_sensible_defaults() {
    let args = json!({"tasks": [
        {"id": "a", "title": "First", "status": "in_progress"},
        {"id": "b", "title": "Second", "status": "completed", "acceptance": "it works", "depends_on": "a"},
        {"title": "Third", "status": "TODO", "evidence": null},
        "Fourth"
    ]});
    let plan = ExecutionPlan::from_update(&args, None).unwrap();
    plan.validate().unwrap();
    assert_eq!(plan.tasks[0].status, PlanTaskStatus::InProgress);
    assert_eq!(plan.tasks[0].acceptance, vec!["Done: First".to_string()]);
    assert_eq!(plan.tasks[1].status, PlanTaskStatus::Pending);
    assert_eq!(plan.tasks[1].acceptance, vec!["it works".to_string()]);
    assert_eq!(plan.tasks[1].depends_on, vec!["a".to_string()]);
    assert_eq!(plan.tasks[2].id, "t3");
    assert_eq!(plan.tasks[3].title, "Fourth");
    assert!(
        plan.tasks
            .iter()
            .filter(|t| t.status == PlanTaskStatus::InProgress)
            .count()
            <= 1
    );
}

#[test]
fn only_an_unblocked_first_task_may_start_in_a_new_plan() {
    let args = json!({"tasks": [
        {"id": "a", "title": "A", "status": "in_progress", "depends_on": ["b"]},
        {"id": "b", "title": "B", "status": "in_progress"},
        {"id": "c", "title": "C", "status": "in_progress"}
    ]});
    let plan = ExecutionPlan::from_update(&args, None).unwrap();
    assert_eq!(plan.tasks[0].status, PlanTaskStatus::Pending);
    assert_eq!(plan.tasks[1].status, PlanTaskStatus::InProgress);
    assert_eq!(plan.tasks[2].status, PlanTaskStatus::Pending);
}

#[test]
fn status_updates_tolerate_extra_fields_and_rewritten_scope() {
    let previous = ExecutionPlan::from_update(
        &json!({"tasks": [{"id": "a", "title": "Original", "acceptance": ["x"], "status": "in_progress"}]}),
        None,
    )
    .unwrap();
    let plan = ExecutionPlan::from_update(
        &json!({"tasks": [{"id": "a", "title": "Reworded", "acceptance": ["y"], "status": "completed", "notes": "n"}]}),
        Some(&previous),
    )
    .unwrap();
    assert_eq!(plan.tasks[0].title, "Original");
    assert_eq!(plan.tasks[0].acceptance, vec!["x".to_string()]);
    assert_eq!(plan.tasks[0].status, PlanTaskStatus::Done);
    plan.validate_transition(&previous).unwrap();
}

#[test]
fn skipping_in_progress_explains_the_allowed_transitions() {
    let previous = ExecutionPlan::from_update(
        &json!({"tasks": [{"id": "a", "title": "A", "status": "pending"}]}),
        None,
    )
    .unwrap();
    let plan = ExecutionPlan::from_update(
        &json!({"tasks": [{"id": "a", "status": "done", "evidence": ["ran it"]}]}),
        Some(&previous),
    )
    .unwrap();
    let err = plan.validate_transition(&previous).unwrap_err();
    assert!(err.contains("in_progress first"), "{err}");
}

#[test]
fn duplicate_ids_and_unknown_dependencies_are_repaired_in_a_new_plan() {
    let args = json!({"tasks": [
        {"id": "a", "title": "A", "depends_on": ["ghost", "a", 2]},
        {"id": "a", "title": "A again"},
        {"id": 3, "title": "Third", "depends_on": [1]}
    ]});
    let plan = ExecutionPlan::from_update(&args, None).unwrap();
    plan.validate().unwrap();
    let ids: Vec<_> = plan.tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["a", "a-2", "3"]);
    assert!(plan.tasks[0].depends_on.is_empty());
    assert!(plan.tasks[2].depends_on.is_empty());
}

#[test]
fn resending_a_completed_task_is_a_no_op() {
    let mut previous = ExecutionPlan {
        tasks: vec![task("a", &[]), task("b", &["a"])],
    };
    previous.tasks[0].status = PlanTaskStatus::Done;
    previous.tasks[0].evidence = vec!["proved".into()];
    let update = json!({"tasks": [
        {"id": "a", "status": "pending", "evidence": ["different"]},
        {"id": "b", "status": "in_progress"}
    ]});
    let next = ExecutionPlan::from_update(&update, Some(&previous)).unwrap();
    next.validate_transition(&previous).unwrap();
    assert_eq!(next.tasks[0].status, PlanTaskStatus::Done);
    assert_eq!(next.tasks[0].evidence, vec!["proved".to_string()]);
    assert_eq!(next.tasks[1].status, PlanTaskStatus::InProgress);
}
