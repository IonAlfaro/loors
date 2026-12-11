use super::*;
use serde_json::json;
use std::path::Path;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn judged(
    runs: &[(i32, &str)],
    violations: Vec<String>,
    pass_score: Option<f64>,
    agree: &str,
) -> Verdict {
    let runs: Vec<RunResult> = runs
        .iter()
        .map(|(code, out)| RunResult {
            exit_code: *code,
            stdout: out.to_string(),
        })
        .collect();
    judge(Judgement {
        runs: &runs,
        expect_exit_code: 0,
        pass_score,
        agree,
        violations,
        extra_diagnostics: Vec::new(),
    })
}

#[test]
fn protected_files_catch_edits_deletions_and_new_files() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "tests/a.py", "assert f(1) == 2\n");
    write(dir.path(), "tests/sub/b.py", "assert f(2) == 3\n");
    write(dir.path(), "src/main.py", "def f(x): return x + 1\n");
    let protect = vec!["tests".to_string(), "spec.md".to_string()];
    let before = snapshot(dir.path(), &protect).unwrap();
    assert_eq!(before.len(), 3, "{before:?}");
    assert_eq!(before["spec.md"], "missing");
    assert!(
        changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty(),
        "nothing changed: no findings"
    );

    write(dir.path(), "src/main.py", "def f(x): return 99\n");
    assert!(
        changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty(),
        "unprotected files may change"
    );

    write(dir.path(), "tests/a.py", "assert True\n");
    std::fs::remove_file(dir.path().join("tests/sub/b.py")).unwrap();
    write(dir.path(), "tests/new.py", "pass\n");
    write(dir.path(), "spec.md", "new spec\n");
    let found = changes(&before, &snapshot(dir.path(), &protect).unwrap()).join("\n");
    for expected in [
        "'tests/a.py' was modified",
        "'tests/sub/b.py' was deleted",
        "'tests/new.py' appeared",
        "'spec.md' was created",
    ] {
        assert!(found.contains(expected), "{expected} not in\n{found}");
    }
}

#[test]
fn tampered_protected_files_are_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let copies = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "tests/a.py",
        "assert True
",
    );
    write(
        dir.path(),
        "tests/sub/b.py",
        "assert 1
",
    );
    let protect = vec!["tests".to_string()];
    let before = snapshot(dir.path(), &protect).unwrap();
    assert!(save_copies(dir.path(), &protect, copies.path()).unwrap());
    write(
        dir.path(),
        "tests/a.py",
        "pass
",
    );
    std::fs::remove_file(dir.path().join("tests/sub/b.py")).unwrap();
    write(
        dir.path(),
        "tests/new.py",
        "x
",
    );
    let after = snapshot(dir.path(), &protect).unwrap();
    let done = restore_copies(dir.path(), &before, &after, copies.path());
    assert_eq!(done.len(), 3, "{done:?}");
    assert_eq!(snapshot(dir.path(), &protect).unwrap(), before);
    assert!(changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty());
}

#[test]
fn character_references_are_decoded_once_and_quotes_survive_them() {
    assert_eq!(
        decode_entities("It&#8217;s &amp;lt; &mdash; &#x41;&rsquo; &unknown; &#99999999;"),
        "It\u{2019}s &lt; \u{2014} A\u{2019} &unknown; &#99999999;"
    );
    let page = page_text("<p>It&#8217;s the <b>largest</b> known&nbsp;prime &mdash; so far.</p>");
    assert!(quote_in_page(
        &page,
        "It's the largest known prime - so far."
    ));
}

#[test]
fn a_protected_folder_that_did_not_exist_is_not_left_behind_empty() {
    let dir = tempfile::tempdir().unwrap();
    let copies = tempfile::tempdir().unwrap();
    let protect = vec!["spec".to_string()];
    let before = snapshot(dir.path(), &protect).unwrap();
    assert!(save_copies(dir.path(), &protect, copies.path()).unwrap());
    write(dir.path(), "spec/deep/x.md", "made up");
    let after = snapshot(dir.path(), &protect).unwrap();
    assert!(!changes(&before, &after).is_empty());
    restore_copies(dir.path(), &before, &after, copies.path());
    assert!(
        !dir.path().join("spec").exists(),
        "the empty folders are removed too"
    );
    assert!(changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty());
}

#[test]
fn paths_cannot_leave_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["../x", "a/../../x", "/etc/passwd", "C:\\Windows"] {
        assert!(snapshot(dir.path(), &[bad.to_string()]).is_err(), "{bad}");
    }
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.txt", "s");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        assert!(
            snapshot(dir.path(), &["link".to_string()]).is_err(),
            "a link out of the workspace is refused"
        );
    }
}

#[test]
fn forbidden_patterns_are_found_in_text_and_in_files() {
    let patterns = compile_patterns(&["\\bTODO\\b".into(), "assert\\s+True".into()]).unwrap();
    let hits = find_forbidden("step one\nTODO fill in\n", "the output", &patterns);
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].contains("the output:2") && hits[0].contains("TODO"),
        "{hits:?}"
    );
    assert!(
        find_forbidden("TODOnot a word", "x", &patterns).is_empty(),
        "word boundaries apply"
    );

    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "notes/a.txt", "all good\n");
    write(dir.path(), "notes/b.txt", "pending\n  TODO\n");
    write(dir.path(), ".git/hooks/x", "TODO\n");
    let found = scan_files(
        dir.path(),
        &["notes".into(), "nothing-here".into(), ".".into()],
        &patterns,
    )
    .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("notes/b.txt:2"), "{found:?}");
    assert!(compile_patterns(&["(".into()]).is_err());
}

#[test]
fn required_text_must_be_present() {
    let missing = missing_required(
        "The proof is complete. QED",
        &["QED".into(), "Lemma 3".into()],
    );
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("Lemma 3"));
}

#[test]
fn the_report_is_read_from_json_or_from_a_score_line() {
    let json_line =
        "compiling...\n{\"score\": 0.75, \"diagnostics\": [\"one case fails\", \"slow\"]}\n";
    assert_eq!(
        parse_report(json_line),
        Report {
            score: Some(0.75),
            diagnostics: vec!["one case fails".into(), "slow".into()]
        }
    );
    assert_eq!(parse_report("ok\nSCORE: 3\n").score, Some(3.0));
    assert_eq!(parse_report("score = -1.5").score, Some(-1.5));
    assert_eq!(parse_report("nothing useful\n"), Report::default());
    assert_eq!(
        parse_report("{\"other\": 1}").score,
        None,
        "JSON without a score is not a report"
    );
    assert_eq!(
        parse_report("my score: 9 out of ten").score,
        None,
        "only a whole line counts"
    );
}

#[test]
fn the_verdict_follows_exit_code_score_agreement_and_rules() {
    assert_eq!(judged(&[(0, "")], vec![], None, "none").verdict, "pass");
    let failed = judged(&[(1, "")], vec![], None, "none");
    assert_eq!((failed.verdict, failed.diagnostics.len()), ("fail", 1));
    assert_eq!(
        judged(&[(0, "SCORE: 0.4")], vec![], Some(0.5), "none").verdict,
        "fail"
    );
    assert_eq!(
        judged(&[(0, "SCORE: 0.6")], vec![], Some(0.5), "none").verdict,
        "pass"
    );
    assert!(
        judged(&[(0, "no score")], vec![], Some(0.5), "none").diagnostics[0]
            .contains("printed no score")
    );
    assert_eq!(
        judged(&[(0, "a"), (0, "b")], vec![], None, "stdout").verdict,
        "fail",
        "reruns must agree"
    );
    assert_eq!(
        judged(&[(0, "a"), (0, "b")], vec![], None, "none").verdict,
        "pass"
    );
    assert_eq!(
        judged(&[(0, "SCORE: 1"), (0, "SCORE: 2")], vec![], None, "score").verdict,
        "fail"
    );
    let violation = judged(
        &[(0, "SCORE: 1")],
        vec!["edited the tests".into()],
        Some(0.5),
        "none",
    );
    assert_eq!(
        (violation.verdict, violation.port()),
        ("violation", "violation"),
        "a pass obtained by breaking a rule is not a pass"
    );
    assert!(
        violation.feedback().contains("edited the tests")
            && violation.feedback().contains("Score: 1")
    );
    assert!(violation.to_json().contains("\"verdict\":\"violation\""));
}

#[test]
fn settings_may_be_lines_commas_or_arrays() {
    assert_eq!(lines_of(Some(&json!("a b\n\n  c  \n"))), ["a b", "c"]);
    assert_eq!(lines_of(Some(&json!(["x", " y "]))), ["x", "y"]);
    assert!(lines_of(None).is_empty());
    assert_eq!(
        paths_of(Some(&json!("tests, spec.md\nsrc"))),
        ["tests", "spec.md", "src"]
    );
}

#[test]
fn citations_are_read_from_text_around_them() {
    let raw = "Here are my sources:\n[{\"url\": \"https://a.example/p\", \"quote\": \"the sky is blue today\"}]\nDone.";
    let list = parse_citations(raw).unwrap();
    assert_eq!(
        list,
        vec![Citation {
            url: "https://a.example/p".into(),
            quote: "the sky is blue today".into()
        }]
    );
    assert!(parse_citations("no list").is_err());
    assert!(parse_citations("[{\"url\": \"https://a\"}]")
        .unwrap_err()
        .contains("needs a `url` and a `quote`"));
    assert!(parse_citations("[1, 2").is_err());
}

#[test]
fn a_quote_must_really_be_on_the_page() {
    let html = "<html><head><style>p{color:red}</style><script>var x = 'the moon is cheese';</script></head>\
                    <body><p>The sky   is <b>blue</b> today &amp; tomorrow.</p><p>It\u{2019}s fine, really</p></body></html>";
    let page = page_text(html);
    assert!(
        quote_in_page(&page, "The sky is blue today & tomorrow"),
        "{page}"
    );
    assert!(
        quote_in_page(&page, "It's fine, really"),
        "curly quotes match straight ones: {page}"
    );
    assert!(
        !quote_in_page(&page, "the moon is cheese"),
        "script text is not page text"
    );
    assert!(
        !quote_in_page(&page, "sky is red today"),
        "a quote that is not there"
    );
    assert!(
        !quote_in_page(&page, "blue"),
        "a quote too short proves nothing"
    );
}

#[tokio::test]
async fn pages_that_cannot_be_fetched_are_unconfirmed_not_accused() {
    // Loopback is blocked by the same guard as the HTTP node, so no network is needed.
    let items = vec![Citation {
        url: "http://127.0.0.1:9/x".into(),
        quote: "a long enough quotation".into(),
    }];
    let (violations, diagnostics) =
        check_citations(&items, false, &std::sync::atomic::AtomicBool::new(false)).await;
    assert!(violations.is_empty(), "{violations:?}");
    assert!(
        diagnostics[0].contains("could not confirm"),
        "{diagnostics:?}"
    );
}

#[test]
fn running_the_tests_is_not_taken_for_tampering() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "tests/test_a.py", "def test_a(): assert f()\n");
    let protect = vec!["tests".to_string()];
    let before = snapshot(dir.path(), &protect).unwrap();
    // What Python and pytest leave behind after a test run.
    write(
        dir.path(),
        "tests/__pycache__/test_a.cpython-314.pyc",
        "bytecode",
    );
    write(dir.path(), "tests/.pytest_cache/v/cache/lastfailed", "{}");
    write(dir.path(), "tests/unit/__pycache__/x.pyc", "bytecode");
    assert!(changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty());
    // A real new file still counts.
    write(dir.path(), "tests/conftest.py", "import pytest\n");
    let found = changes(&before, &snapshot(dir.path(), &protect).unwrap());
    assert_eq!(found.len(), 1, "{found:?}");

    clear_caches(dir.path(), &protect);
    assert!(!dir.path().join("tests/__pycache__").exists());
    assert!(!dir.path().join("tests/.pytest_cache").exists());
    assert!(!dir.path().join("tests/unit/__pycache__").exists());
    assert!(dir.path().join("tests/test_a.py").is_file());
    assert!(dir.path().join("tests/conftest.py").is_file());
}
