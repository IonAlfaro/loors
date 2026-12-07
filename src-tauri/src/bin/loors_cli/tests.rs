use super::*;
use loors_lib::headless::{ConcurrencyPolicy, RuntimeBackendKind};
use std::path::PathBuf;

fn vec_s(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn global_data_dir_and_equals_flags_parse_cleanly() {
    let (dir, rest) = extract_global_data_dir(&vec_s(&[
        "--data-dir=/var/lib/loors",
        "up",
        "hourly.loors.json",
        "--health-port=9090",
    ]))
    .unwrap();
    assert_eq!(dir.as_deref(), Some("/var/lib/loors"));
    assert_eq!(
        rest,
        vec_s(&["up", "hourly.loors.json", "--health-port", "9090"])
    );
}

#[test]
fn service_args_parse_for_up_and_daemon() {
    let up = parse_service_args(
        &vec_s(&[
            "bot.loors.json",
            "--id",
            "telegram-bot",
            "--concurrency",
            "parallel",
            "--max-concurrent",
            "4",
            "--run-now",
            "--health-port",
            "8088",
        ]),
        false,
    )
    .unwrap();
    assert_eq!(up.targets.len(), 1);
    assert_eq!(up.targets[0].service_id.as_deref(), Some("telegram-bot"));
    assert_eq!(up.concurrency, Some(ConcurrencyPolicy::Parallel));
    assert_eq!(up.max_concurrent, Some(4));
    assert!(up.run_immediately);
    assert_eq!(up.health_port, Some(8088));

    // `up` rejects multiple workflows
    assert!(parse_service_args(&vec_s(&["a.loors.json", "b.loors.json"]), false).is_err());

    // `daemon` accepts multiple workflows + --dir
    let daemon = parse_service_args(
        &vec_s(&["a.loors.json", "b.loors.json", "--dir", "./services"]),
        true,
    )
    .unwrap();
    assert_eq!(daemon.targets.len(), 2);
    assert_eq!(daemon.scan_dir, Some(PathBuf::from("./services")));
}

#[test]
fn backend_and_loopback_validation_are_strict() {
    assert!(matches!(
        parse_backend("CUDA"),
        Ok(RuntimeBackendKind::Cuda)
    ));
    assert!(parse_backend("tpu").is_err());
    assert!(is_loopback_host("127.0.0.1"));
    assert!(is_loopback_host("localhost"));
    assert!(is_loopback_host("::1"));
    assert!(is_loopback_host("[::1]"));
    assert!(!is_loopback_host("0.0.0.0"));
    assert!(!is_loopback_host("10.0.0.5"));
}
