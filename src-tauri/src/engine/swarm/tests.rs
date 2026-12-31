use super::*;
use crate::hardware::HardwareProfile;
use crate::inference::ChatMessage;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

#[tokio::test]
async fn worktree_integrates_committed_staged_and_new_files_and_preserves_conflicts() {
    let repo = tempfile::tempdir().unwrap();
    let workspace = repo.path().to_str().unwrap();
    run_git_cmd(workspace, &["init"]).await.unwrap();
    run_git_cmd(workspace, &["config", "core.autocrlf", "false"])
        .await
        .unwrap();
    let commit = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-m",
        "test",
    ];
    fs::write(repo.path().join("tracked"), "original\n").unwrap();
    run_git_cmd(workspace, &["add", "."]).await.unwrap();
    run_git_cmd(workspace, &commit).await.unwrap();
    fs::write(repo.path().join("user-change"), "keep me\n").unwrap();

    let (checkout, base) = create_worker_checkout(workspace).await.unwrap();
    let worker = checkout.to_str().unwrap();
    assert_eq!(
        fs::read_to_string(checkout.join("user-change")).unwrap(),
        "keep me\n"
    );
    fs::write(checkout.join("tracked"), "committed\n").unwrap();
    run_git_cmd(worker, &["add", "tracked"]).await.unwrap();
    run_git_cmd(worker, &commit).await.unwrap();
    fs::write(checkout.join("staged"), "staged\n").unwrap();
    run_git_cmd(worker, &["add", "staged"]).await.unwrap();
    let binary = [0, 255, 42];
    fs::write(checkout.join("new"), binary).unwrap();
    integrate_worker_checkout(workspace, &checkout, &base)
        .await
        .unwrap();
    assert!(!checkout.exists());
    assert_eq!(
        fs::read_to_string(repo.path().join("tracked")).unwrap(),
        "committed\n"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("staged")).unwrap(),
        "staged\n"
    );
    assert_eq!(fs::read(repo.path().join("new")).unwrap(), binary);
    assert!(run_git_cmd(workspace, &["diff", "--cached", "--quiet"])
        .await
        .is_ok());

    let (checkout, base) = create_worker_checkout(workspace).await.unwrap();
    assert_eq!(fs::read(checkout.join("new")).unwrap(), binary);
    fs::write(checkout.join("tracked"), "worker\n").unwrap();
    fs::write(repo.path().join("tracked"), "user\n").unwrap();
    let err = integrate_worker_checkout(workspace, &checkout, &base)
        .await
        .unwrap_err();
    assert!(err.contains("Worktree preserved"));
    assert!(checkout.parent().unwrap().join("delivery.diff").is_file());
    assert_eq!(
        fs::read_to_string(repo.path().join("tracked")).unwrap(),
        "user\n"
    );
    run_git_cmd(
        workspace,
        &["worktree", "remove", "--force", checkout.to_str().unwrap()],
    )
    .await
    .unwrap();
    let _ = fs::remove_file(checkout.parent().unwrap().join("delivery.diff"));
    let _ = fs::remove_file(checkout.parent().unwrap().join("snapshot.index"));
    let _ = fs::remove_dir(checkout.parent().unwrap());
}

#[test]
fn board_persists_jsonl_and_tracks_deltas() {
    let tmp = std::env::temp_dir().join(format!(
        "loors-swarm-test-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::create_dir_all(&tmp).unwrap();
    let board = SwarmBoard::new(&tmp.to_string_lossy(), "run-1");
    let e1 = board.post("coordinator", vec!["backend".into()], "Implementa API");
    let e2 = board.post("backend", vec!["qa".into()], "API lista");
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 2);
    assert_eq!(board.read_since(0).len(), 2);
    assert_eq!(board.read_since(1).len(), 1);
    assert_eq!(board.read_since(1)[0].from, "backend");
    assert!(board.format_transcript(10).contains("@backend"));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn workers_only_see_board_entries_addressed_to_them() {
    let tmp = tempfile::tempdir().unwrap();
    let board = SwarmBoard::new(&tmp.path().to_string_lossy(), "run-2");
    board.post("coordinator", vec!["gaming".into()], "Tu turno");
    board.post("cybersecurity", vec!["coordinator".into()], "Pista A");
    board.post(
        "technology",
        vec!["coordinator".into(), "gaming".into()],
        "Pista B",
    );
    let seen = board.read_since_for(0, "gaming");
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|e| e.from != "cybersecurity"));
    assert_eq!(board.read_since(0).len(), 3);
}

#[test]
fn duplicate_urls_across_desks_are_reported_once() {
    let tmp = tempfile::tempdir().unwrap();
    let board = SwarmBoard::new(&tmp.path().to_string_lossy(), "run-3");
    board.post(
        "gaming",
        vec!["coordinator".into()],
        "Pista: https://example.com/a/story/?utm=1.",
    );
    board.post(
        "cybersecurity",
        vec!["coordinator".into()],
        "Misma: <https://EXAMPLE.com/a/story#x>",
    );
    board.post(
        "technology",
        vec!["coordinator".into()],
        "Otra https://example.com/other",
    );
    let report = board.duplicate_url_report().unwrap();
    assert!(report.contains("https://example.com/a/story"));
    assert!(report.contains("@gaming") && report.contains("@cybersecurity"));
    assert!(!report.contains("other"));
}

#[test]
fn old_tool_output_is_cut_first_when_over_budget() {
    let msg = |role: &str, text: String| ChatMessage {
        role: role.into(),
        content: Some(text),
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
        reasoning: None,
    };
    let mut m = vec![
        msg("system", "s".repeat(100)),
        msg("tool", "a".repeat(8000)),
        msg("tool", "b".repeat(8000)),
        msg("tool", "c".repeat(8000)),
    ];
    compact_tool_history(&mut m, 10_000);
    assert!(m[1].content.as_ref().unwrap().len() < 600);
    assert!(m[2].content.as_ref().unwrap().len() < 600);
    assert_eq!(m[3].content.as_ref().unwrap().len(), 8000);
    let mut small = vec![msg("tool", "x".repeat(100))];
    compact_tool_history(&mut small, 10_000);
    assert_eq!(small[0].content.as_ref().unwrap().len(), 100);
}

#[test]
fn swarm_config_reads_peer_messaging_and_auto_start() {
    let defaults = parse_swarm_config(&HashMap::new(), "o".into(), "c".into());
    assert!(defaults.peer_messaging && !defaults.auto_start && !defaults.partial_ok);
    let raw = HashMap::from([
        ("peerMessaging".to_string(), json!(false)),
        ("autoStart".to_string(), json!(true)),
    ]);
    let cfg = parse_swarm_config(&raw, "o".into(), "c".into());
    assert!(!cfg.peer_messaging && cfg.auto_start);
}

#[test]
fn all_delivered_requires_a_non_failed_report_from_every_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let board = SwarmBoard::new(&tmp.path().to_string_lossy(), "run-4");
    let ids = vec!["a".to_string(), "b".to_string()];
    assert!(!board.all_delivered(&ids));
    board.post("a", vec!["coordinator".into()], "Pista A");
    board.post("b", vec!["coordinator".into()], "[FAILED] sin red");
    assert!(!board.all_delivered(&ids));
    board.post("b", vec!["coordinator".into()], "Pista B");
    assert!(board.all_delivered(&ids));
    assert!(!board.all_delivered(&[]));
}

#[test]
fn claimed_files_must_exist_and_follow_the_format() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().to_string_lossy().to_string();
    let fmt = FileFormat {
        min_lines: 2,
        max_lines: 4,
        max_first_line_chars: 300,
        max_line_chars: 160,
    };
    fs::write(tmp.path().join("query-gaming.txt"), "Titular\nfrase corta").unwrap();
    fs::write(
        tmp.path().join("query-tech.txt"),
        format!("Titular\n{}", "x".repeat(200)),
    )
    .unwrap();
    let required = vec![
        "query-gaming.txt".to_string(),
        "query-tech.txt".to_string(),
        "query-cybersecurity.txt".to_string(),
    ];
    assert!(
        unfit_claimed_files(&ws, &required, Some(&fmt), "Guardado query-gaming.txt").is_empty()
    );
    let missing = unfit_claimed_files(
        &ws,
        &required,
        Some(&fmt),
        "Guardado query-cybersecurity.txt",
    );
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("does not exist"));
    let too_long = unfit_claimed_files(&ws, &required, Some(&fmt), "Guardado query-tech.txt");
    assert!(too_long[0].contains("200 characters"));
    assert!(unfit_claimed_files(&ws, &required, Some(&fmt), "Me abstengo").is_empty());
}

#[test]
fn file_format_matches_how_the_query_is_read() {
    let fmt = FileFormat {
        min_lines: 2,
        max_lines: 4,
        max_first_line_chars: 300,
        max_line_chars: 160,
    };
    assert!(validate_file_format("Headline\none sentence", &fmt).is_none());
    assert!(validate_file_format("Headline only", &fmt)
        .unwrap()
        .contains("at least 2"));
    assert!(validate_file_format("a\nb\nc\nd\ne", &fmt)
        .unwrap()
        .contains("maximum is 4"));
    assert!(validate_file_format("a\n\nb", &fmt)
        .unwrap()
        .contains("empty"));
}

#[test]
fn extract_mentions_normalizes_and_expands_all() {
    let workers = vec![
        "backend".to_string(),
        "frontend".to_string(),
        "qa".to_string(),
    ];
    let m1 = extract_mentions(
        Some(vec!["@Backend".into()]),
        "avisa a @qa cuando acabes",
        &workers,
    );
    assert_eq!(m1, vec!["backend".to_string(), "qa".to_string()]);

    let m2 = extract_mentions(Some(vec!["all".into()]), "arrancad", &workers);
    assert_eq!(m2, workers);

    let m3 = extract_mentions(None, "reportando a @coordinator y @ghost", &workers);
    assert_eq!(m3, vec!["coordinator".to_string()]);
}

#[test]
fn swarm_config_parses_defaults_and_workers() {
    let cfg = parse_swarm_config(&HashMap::new(), "Objetivo".into(), "Coordina".into());
    assert_eq!(cfg.planning_mode, "auto");
    assert_eq!(cfg.max_rounds, 8);
    assert_eq!(cfg.max_concurrency, 0);
    assert!(cfg.workers.is_empty());
    assert!(!cfg.use_worktrees);

    let mut raw = HashMap::new();
    raw.insert("planningMode".into(), json!("manual"));
    raw.insert("maxRounds".into(), json!(5));
    raw.insert("useWorktrees".into(), json!(true));
    raw.insert(
        "workers".into(),
        json!([
            { "id": "Backend Dev!", "name": "Backend", "role": "API", "tools": ["read_file"] }
        ]),
    );
    let cfg2 = parse_swarm_config(&raw, "Obj".into(), "Coord".into());
    assert_eq!(cfg2.planning_mode, "manual");
    assert_eq!(cfg2.max_rounds, 5);
    assert!(cfg2.use_worktrees);
    assert_eq!(cfg2.workers.len(), 1);
    assert_eq!(cfg2.workers[0].id, "backend-dev-");
    raw.insert(
        "workers".into(),
        json!([
            { "id": "no-tools", "name": "No tools", "tools": [] },
            { "id": "default-tools", "name": "Default tools" }
        ]),
    );
    let cfg = parse_swarm_config(&raw, "Obj".into(), "Coord".into());
    assert!(cfg.workers[0].tools.is_empty());
    assert_eq!(cfg.workers[1].tools, default_worker_tools());
}

#[test]
fn swarm_tool_definitions_restricts_finish_and_spawn_to_coordinator() {
    let coord_auto = swarm_tool_definitions(true, true);
    let coord_manual = swarm_tool_definitions(true, false);
    let worker_tools = swarm_tool_definitions(false, false);
    assert!(coord_auto
        .iter()
        .any(|t| t["function"]["name"] == "swarm_finish"));
    assert!(coord_auto
        .iter()
        .any(|t| t["function"]["name"] == "swarm_spawn_worker"));
    assert!(coord_auto
        .iter()
        .any(|t| t["function"]["name"] == "swarm_spawn_batch"));
    assert!(!coord_manual
        .iter()
        .any(|t| t["function"]["name"] == "swarm_spawn_worker"));
    assert!(!worker_tools
        .iter()
        .any(|t| t["function"]["name"] == "swarm_finish"));
}

#[test]
fn hardware_concurrency_scales_for_cloud_vs_local() {
    let hw = HardwareProfile {
        os: "windows".into(),
        arch: "x86_64".into(),
        cpu_brand: "Ryzen".into(),
        cpu_cores: 16,
        total_ram_mb: 32768,
        available_ram_mb: None,
        largest_free_vram_mb: None,
        largest_free_gtt_mb: None,
        metal_recommended_working_set_mb: None,
        dxgi_memory_budgets: Vec::new(),
        shared_memory_likely: false,
        gpus: vec![crate::hardware::GpuInfo {
            name: "RTX 4090".into(),
            vendor: "NVIDIA".into(),
            vram_mb: Some(24576),
        }],
        recommended_backend: RuntimeBackendKind::Cuda,
        available_backends: vec![RuntimeBackendKind::Cuda],
    };
    let (cloud_slots, _) = compute_hardware_concurrency(&hw, "cloud::openai::gpt-4o", false);
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("model-00001-of-00002.gguf");
    let second = dir.path().join("model-00002-of-00002.gguf");
    fs::write(&first, b"first").unwrap();
    let model_path = first.to_str().unwrap();
    assert_eq!(compute_hardware_concurrency(&hw, model_path, false).0, 1);
    fs::write(&second, b"second").unwrap();
    let (local_slots, _) = compute_hardware_concurrency(&hw, model_path, false);
    assert!(cloud_slots >= 6);
    assert!((2..=4).contains(&local_slots));
    let mut constrained = hw.clone();
    constrained.available_ram_mb = Some(1024);
    assert_eq!(
        compute_hardware_concurrency(&constrained, model_path, false).0,
        1
    );
}

#[test]
fn execution_context_renders_swarm_variables() {
    let ctx = crate::engine::types::ExecutionContext {
        last: crate::engine::types::LastOutputs {
            swarm: crate::engine::types::SwarmAnswer {
                output: "Feature shipped and verified".into(),
                board: "[#1 @coordinator -> @backend] Build API".into(),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let rendered = ctx.render_template("OUT={{swarm_output}} | BOARD={{swarm_board}}");
    assert!(rendered.contains("Feature shipped and verified"));
    assert!(rendered.contains("[#1 @coordinator -> @backend] Build API"));
}
