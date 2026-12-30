//! What counts as proof that a change was checked: commands, their exit codes and denied
//! permissions.

use super::command_tracking::{
    command_exit_code, permission_commands, RejectedCommandPermission, RejectedCommands,
    TurnCommandVerification,
};
use super::types::AgentToolCallRecord;
use serde_json::json;

#[test]
fn permission_commands_match_across_shell_tools() {
    let original = json!({"command": "python -m unittest"});
    let redirected = json!({"command": " python -m unittest 2>&1 ", "image": "python"});
    let rejected: std::collections::HashSet<_> =
        permission_commands("run_cmd", &original).collect();
    for tool in ["run_bg_cmd", "schedule_task", "docker_exec", "debug_crash"] {
        assert!(permission_commands(tool, &redirected).any(|command| rejected.contains(command)));
    }
    assert!(permission_commands(
        "differential_test",
        &json!({
            "cmd_a": "python --version", "cmd_b": "python -m unittest"
        })
    )
    .any(|command| rejected.contains(command)));
    assert!(!permission_commands("write_file", &original).any(|command| rejected.contains(command)));
    assert!(
        !permission_commands("run_cmd", &json!({"command": "python -m unittest other"}))
            .any(|command| rejected.contains(command))
    );
}

#[test]
fn command_result_uses_only_header() {
    assert_eq!(command_exit_code("exit_code: 0\nstdout:\nok"), Some(0));
    assert_eq!(
        command_exit_code("exit_code: 1\nstdout:\nexit_code: 0"),
        Some(1)
    );
    assert_eq!(command_exit_code("spawn failed\nexit_code: 0"), None);
    assert_eq!(command_exit_code("exit_code: -1"), Some(-1));
}

#[test]
fn only_local_post_edit_check_can_request_permission_again() {
    use RejectedCommandPermission::{AskAfterEdit, Blocked, Unrestricted};

    let mut rejected = RejectedCommands::default();
    let mut verification =
        TurnCommandVerification::from_prompt("Before editing, run `cd . && node test.cjs`.");
    let commands = || std::iter::once("node test.cjs");
    rejected.record_denial(
        "run_cmd",
        std::iter::once("cd . && node test.cjs"),
        &verification,
    );

    assert_eq!(rejected.permission("run_cmd", commands(), false), Blocked);
    for tool in ["docker_exec", "run_bg_cmd", "schedule_task", "debug_crash"] {
        assert_eq!(rejected.permission(tool, commands(), true), Blocked);
    }
    assert_eq!(
        rejected.permission("run_cmd", commands(), true),
        AskAfterEdit
    );
    assert_eq!(
        rejected.permission("run_cmd", std::iter::once("node other.cjs"), true),
        Unrestricted,
    );

    verification.edited = true;
    rejected.record_denial("run_cmd", commands(), &verification);
    assert_eq!(rejected.permission("run_cmd", commands(), true), Blocked);
}

#[test]
fn passing_post_edit_check_does_not_replace_denied_reproduction() {
    let prompt = "Run `node test.cjs` before editing and again after the fix.";
    let tool = |name: &str, command: &str, status: &str, output: &str| -> AgentToolCallRecord {
        serde_json::from_value(json!({
            "id": name,
            "name": name,
            "argsJson": json!({ "command": command }).to_string(),
            "status": status,
            "outputPreview": output,
            "exitCode": command_exit_code(output),
            "durationMs": 0
        }))
        .unwrap()
    };
    let denied = tool("run_cmd", "cd workspace && node test.cjs", "denied", "");
    let reproduced = tool(
        "run_cmd",
        "node test.cjs",
        "error",
        "exit_code: 1\nstdout:\n",
    );
    let edit = tool("edit_file", "", "success", "");
    let passed = tool(
        "run_cmd",
        "node test.cjs",
        "success",
        "exit_code: 0\nstdout:\n",
    );

    let mut verification = TurnCommandVerification::from_prompt(prompt);
    for record in [&denied, &edit, &passed] {
        verification.observe(record, prompt);
    }
    assert_eq!(
            verification.incomplete_summary(),
            Some("A post-edit command passed, but the requested pre-edit check was denied and remains unverified.")
        );

    let mut verification = TurnCommandVerification::from_prompt(prompt);
    for record in [&denied, &reproduced, &edit, &passed] {
        verification.observe(record, prompt);
    }
    assert_eq!(verification.incomplete_summary(), None);
    let wrapped = tool(
        "run_cmd",
        "cd . && node test.cjs 2>&1",
        "success",
        "exit_code: 0",
    );
    let diff = tool("run_cmd", "git diff --check", "success", "exit_code: 0");
    let failed_related = tool("run_cmd", "node related.cjs", "error", "exit_code: 1");
    for record in [&wrapped, &diff, &failed_related] {
        verification.observe(record, prompt);
    }
    let passed_related = tool("run_cmd", "node related.cjs", "success", "exit_code: 0");
    verification.observe(&passed_related, prompt);
    let mut verification: TurnCommandVerification =
        serde_json::from_value(serde_json::to_value(verification).unwrap()).unwrap();
    verification.observe(&failed_related, prompt);
    verification.observe(&passed_related, prompt);
    verification.observe(&edit, prompt);
    verification.observe(&passed, prompt);

    let prompt = "Antes de editar, ejecuta `node test.cjs`. Luego verifica el arreglo.";
    let mut verification = TurnCommandVerification::from_prompt(prompt);
    verification.observe(&edit, prompt);
    // A checkpoint after editing must retain the pre-edit requirement when resumed.
    let checkpoint = serde_json::to_value(&verification).unwrap();
    let mut verification: TurnCommandVerification = serde_json::from_value(checkpoint).unwrap();
    verification.observe(&passed, "/resume");
    assert_eq!(
            verification.incomplete_summary(),
            Some("A post-edit command passed, but a requested pre-edit check was not run before editing.")
        );

    let prompt = "After editing, run `node test.cjs`.";
    let mut verification = TurnCommandVerification::from_prompt(prompt);
    for record in [&edit, &passed] {
        verification.observe(record, prompt);
    }
    assert_eq!(verification.incomplete_summary(), None);

    let mut verification = TurnCommandVerification::from_prompt(prompt);
    for record in [&edit, &failed_related, &diff, &passed] {
        verification.observe(record, prompt);
    }
    assert!(verification.incomplete_summary().is_some());
    verification.observe(&passed_related, prompt);
    assert_eq!(verification.incomplete_summary(), None);
}

#[test]
fn a_denied_post_edit_check_does_not_outlast_a_passing_one() {
    let prompt = "Build the page.";
    let tool = |name: &str, command: &str, status: &str, output: &str| -> AgentToolCallRecord {
        serde_json::from_value(json!({
            "id": name,
            "name": name,
            "argsJson": json!({ "command": command }).to_string(),
            "status": status,
            "outputPreview": output,
            "exitCode": command_exit_code(output),
            "durationMs": 0
        }))
        .unwrap()
    };
    let edit = tool("edit_file", "", "success", "");
    let denied = tool(
        "run_cmd",
        "python3 -c \"check\" && node --check x.js",
        "denied",
        "",
    );
    let passed = tool(
        "run_cmd",
        "node --check x.js",
        "success",
        "exit_code: 0\nstdout:\n",
    );

    let mut verification = TurnCommandVerification::from_prompt(prompt);
    for record in [&edit, &denied, &passed] {
        verification.observe(record, prompt);
    }
    assert_eq!(verification.incomplete_summary(), None);
}
