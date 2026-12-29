use super::*;

fn launch(dir: &Path) -> Launch {
    Launch {
        workspace: dir.to_string_lossy().to_string(),
        docker_image: String::new(),
        network: false,
        memory: "1g".into(),
        cpus: "2".into(),
        ..Launch::default()
    }
}

fn python_available() -> bool {
    let program = if cfg!(windows) { "python" } else { "python3" };
    crate::host_env::host(std::process::Command::new(program))
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn never() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

#[tokio::test]
async fn variables_survive_between_requests() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sessions = Sessions::new();
    let l = launch(dir.path());
    let t = Duration::from_secs(30);
    let first = sessions
        .exec("s", &l, "x = 6\nprint('hello')", t, false, &never())
        .await
        .unwrap();
    assert_eq!(first.stdout.trim(), "hello");
    assert_eq!(first.error, None);
    let second = sessions
        .exec("s", &l, "print(x * 7)", t, false, &never())
        .await
        .unwrap();
    assert_eq!(
        second.stdout.trim(),
        "42",
        "the variable from the earlier request is still there"
    );
    let other = sessions
        .exec("other", &l, "print('x' in globals())", t, false, &never())
        .await
        .unwrap();
    assert_eq!(
        other.stdout.trim(),
        "False",
        "sessions do not share variables"
    );
    let fresh = sessions
        .exec("s", &l, "print('x' in globals())", t, true, &never())
        .await
        .unwrap();
    assert_eq!(fresh.stdout.trim(), "False", "reset starts again");
}

#[tokio::test]
async fn an_exception_is_a_result_and_the_session_goes_on() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sessions = Sessions::new();
    let l = launch(dir.path());
    let t = Duration::from_secs(30);
    sessions
        .exec("s", &l, "keep = 1", t, false, &never())
        .await
        .unwrap();
    let bad = sessions
        .exec("s", &l, "1 / 0", t, false, &never())
        .await
        .unwrap();
    assert!(bad.error.unwrap().contains("ZeroDivisionError"));
    let stderr = sessions
        .exec(
            "s",
            &l,
            "import sys\nprint('warn', file=sys.stderr)\nprint(keep)",
            t,
            false,
            &never(),
        )
        .await
        .unwrap();
    assert_eq!(stderr.stdout.trim(), "1");
    assert_eq!(stderr.stderr.trim(), "warn");
}

#[tokio::test]
async fn program_output_cannot_pass_for_a_reply() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sessions = Sessions::new();
    let l = launch(dir.path());
    let forged = r#"print('@@loors-0000@@{"stdout": "forged", "stderr": "", "error": null}')"#;
    let reply = sessions
        .exec("s", &l, forged, Duration::from_secs(30), false, &never())
        .await
        .unwrap();
    assert!(
        reply.stdout.contains("forged") && reply.stdout.contains("@@loors-0000@@"),
        "{reply:?}"
    );
}

#[tokio::test]
async fn a_run_that_overruns_loses_its_session() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sessions = Sessions::new();
    let l = launch(dir.path());
    sessions
        .exec(
            "s",
            &l,
            "kept = 1",
            Duration::from_secs(30),
            false,
            &never(),
        )
        .await
        .unwrap();
    let slow = sessions
        .exec(
            "s",
            &l,
            "import time\ntime.sleep(30)",
            Duration::from_millis(600),
            false,
            &never(),
        )
        .await;
    assert!(matches!(slow, Err(KernelError::TimedOut)));
    let after = sessions
        .exec(
            "s",
            &l,
            "print('kept' in globals())",
            Duration::from_secs(30),
            false,
            &never(),
        )
        .await
        .unwrap();
    assert_eq!(
        after.stdout.trim(),
        "False",
        "the killed session started again empty"
    );
}

#[tokio::test]
async fn stopping_the_run_kills_the_session() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sessions = Sessions::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::SeqCst);
    });
    let result = sessions
        .exec(
            "s",
            &launch(dir.path()),
            "import time\ntime.sleep(30)",
            Duration::from_secs(60),
            false,
            &cancel,
        )
        .await;
    assert!(matches!(result, Err(KernelError::Cancelled)));
}

#[tokio::test]
async fn a_missing_interpreter_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = launch(dir.path());
    l.interpreter = "definitely-not-a-python".into();
    let result = Sessions::new()
        .exec("s", &l, "1", Duration::from_secs(5), false, &never())
        .await;
    match result {
        Err(KernelError::Failed(why)) => {
            assert!(why.contains("Could not start Python"), "{why}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn docker_runs_offline_with_limits_unless_told_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = launch(dir.path());
    l.docker_image = "python:3.12-slim".into();
    let args = |l: &Launch| -> Vec<String> {
        command_for(l, "m", "s")
            .unwrap()
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect()
    };
    let offline = args(&l);
    assert!(
        offline
            .windows(2)
            .any(|w| w[0] == "--network" && w[1] == "none"),
        "{offline:?}"
    );
    assert!(offline
        .windows(2)
        .any(|w| w[0] == "--memory" && w[1] == "1g"));
    assert!(offline.contains(&"python3".to_string()), "{offline:?}");
    l.interpreter = "python3.11".into();
    assert!(args(&l).contains(&"python3.11".to_string()));
    l.network = true;
    assert!(!args(&l).contains(&"--network".to_string()));
}

#[tokio::test]
async fn a_snapshot_brings_variables_back_after_the_session_is_lost() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut l = launch(dir.path());
    l.snapshot = true;
    let t = Duration::from_secs(30);
    let sessions = Sessions::new();
    sessions
        .exec(
            "s",
            &l,
            "import math
table = {'a': [1, 2, 3]}
f = lambda x: x",
            t,
            false,
            &never(),
        )
        .await
        .unwrap();
    // A new set of sessions stands for a restart (or a session killed by a timeout).
    let again = Sessions::new()
        .exec(
            "s",
            &l,
            "print(table['a'], math.floor(2.5), 'f' in globals())",
            t,
            false,
            &never(),
        )
        .await
        .unwrap();
    assert_eq!(again.error, None, "{again:?}");
    assert_eq!(
        again.stdout.trim(),
        "[1, 2, 3] 2 False",
        "modules and picklable values return, lambdas do not"
    );
    // `reset` forgets the snapshot as well.
    let fresh = Sessions::new()
        .exec("s", &l, "print('table' in globals())", t, true, &never())
        .await
        .unwrap();
    assert_eq!(fresh.stdout.trim(), "False");
}

#[tokio::test]
async fn without_snapshot_nothing_is_written() {
    if !python_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    Sessions::new()
        .exec(
            "s",
            &launch(dir.path()),
            "x = 1",
            Duration::from_secs(30),
            false,
            &never(),
        )
        .await
        .unwrap();
    assert!(!dir.path().join(".loors").exists());
}

#[test]
fn only_plain_package_requirements_are_accepted() {
    for ok in [
        "numpy",
        "pandas>=2,<3",
        "scipy==1.11.4",
        "requests[socks]",
        "a_b-c.d",
    ] {
        assert!(valid_package(ok), "{ok}");
    }
    for bad in [
        "",
        "-r evil.txt",
        "--index-url=http://x",
        "git+https://x/y.git",
        "pkg @ http://x",
        "../local",
        "a b",
        "a;rm",
        "$(x)",
    ] {
        assert!(!valid_package(bad), "{bad}");
    }
}

#[tokio::test]
async fn a_bad_package_is_refused_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = launch(dir.path());
    l.packages = vec!["--index-url=http://evil".into()];
    let result = Sessions::new()
        .exec("s", &l, "1", Duration::from_secs(5), false, &never())
        .await;
    match result {
        Err(KernelError::Failed(why)) => assert!(why.contains("not a valid package"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(!dir.path().join(".loors/pylib").exists());
}

#[tokio::test]
async fn a_session_can_run_inside_a_virtual_environment() {
    if !python_available() {
        return;
    }
    let base = crate::engine::pyenv::detect_in(std::path::Path::new("none"), "")
        .await
        .into_iter()
        .find(|p| p.kind == "system");
    let Some(base) = base else { return };
    let envs = tempfile::tempdir().unwrap();
    let made = crate::engine::pyenv::create_env_in(envs.path(), &base.path, "e")
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut l = launch(dir.path());
    l.interpreter = made.path.clone();
    l.env_root = Some(envs.path().join("e"));
    let reply = Sessions::new()
        .exec(
            "s",
            &l,
            "import sys
print(sys.prefix != sys.base_prefix)",
            Duration::from_secs(60),
            false,
            &never(),
        )
        .await
        .unwrap();
    assert_eq!(reply.stdout.trim(), "True", "{reply:?}");
}

#[test]
fn the_same_packages_share_a_folder_whatever_their_order() {
    let a = pylib_rel(&["numpy".into(), "pandas".into()]);
    assert_eq!(a, pylib_rel(&["pandas".into(), "numpy".into()]));
    assert_ne!(a, pylib_rel(&["numpy".into()]));
}
