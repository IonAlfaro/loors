use super::*;
use serde_json::json;
use serde_json::{Map, Value};
use std::io::Write;
use std::sync::Arc;

fn data(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("research"));
    (dir, store)
}

#[test]
fn an_empty_store_reads_as_empty() {
    let (_dir, store) = store();
    assert!(store.state().entries.is_empty());
    assert_eq!(store.digest(500), "");
}

#[test]
fn writing_the_same_values_again_changes_nothing() {
    let (_dir, store) = store();
    assert!(store
        .upsert(
            Kind::Claim,
            "c1",
            "n1",
            data(json!({"text": "A", "status": "open"}))
        )
        .unwrap());
    assert!(
        !store
            .upsert(Kind::Claim, "c1", "n1", data(json!({"text": "A"})))
            .unwrap(),
        "a repeated node adds nothing"
    );
    assert!(store
        .upsert(
            Kind::Claim,
            "c1",
            "n2",
            data(json!({"status": "supported"}))
        )
        .unwrap());
    let log = std::fs::read_to_string(store.log_path()).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(
        log.lines().nth(1).unwrap().contains("supported")
            && !log.lines().nth(1).unwrap().contains("\"A\""),
        "only the delta is logged"
    );
    let state = store.state();
    let claim = state.get(Kind::Claim, "c1").unwrap();
    assert_eq!(
        (claim.str_field("text"), claim.status(), claim.by.as_str()),
        (Some("A"), "supported", "n2")
    );
}

#[test]
fn a_line_cut_short_is_skipped_and_reported() {
    let (_dir, store) = store();
    store
        .upsert(Kind::Question, "q1", "n", data(json!({"text": "Why?"})))
        .unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(store.log_path())
        .unwrap();
    file.write_all(b"{\"ts\":1,\"kind\":\"cla").unwrap();
    let state = store.state();
    assert_eq!((state.entries.len(), state.skipped_lines), (1, 1));
    assert!(store.digest(500).contains("1 unreadable"));
}

#[test]
fn keys_and_sizes_are_checked() {
    let (_dir, store) = store();
    assert!(store.upsert(Kind::Claim, "  ", "n", Map::new()).is_err());
    assert!(store.upsert(Kind::Claim, "a\nb", "n", Map::new()).is_err());
    assert!(store
        .upsert(Kind::Claim, &"k".repeat(201), "n", Map::new())
        .is_err());
    let huge = data(json!({"text": "x".repeat(MAX_EVENT_BYTES)}));
    assert!(store
        .upsert(Kind::Claim, "big", "n", huge)
        .unwrap_err()
        .contains("at most"));
}

#[test]
fn the_digest_puts_open_work_first_and_respects_its_limit() {
    let (_dir, store) = store();
    store
        .upsert(
            Kind::Claim,
            "done",
            "n",
            data(json!({"text": "settled thing", "status": "supported"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::Claim,
            "c1",
            "n",
            data(json!({"text": "the open claim"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::Evidence,
            "e1",
            "n",
            data(json!({"claim": "c1", "text": "a measurement"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::DeadEnd,
            "d1",
            "n",
            data(json!({"text": "brute force", "why": "too slow"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::Question,
            "q1",
            "n",
            data(json!({"text": "what is n?"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::Question,
            "q2",
            "n",
            data(json!({"text": "known", "status": "answered"})),
        )
        .unwrap();
    store
        .upsert(Kind::Score, "attempt-1", "n", data(json!({"value": 0.5})))
        .unwrap();
    let full = store.digest(4000);
    let pos = |needle: &str| {
        full.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing in\n{full}"))
    };
    assert!(pos("the open claim") < pos("brute force") && pos("brute force") < pos("what is n?"));
    assert!(pos("what is n?") < pos("attempt-1") && pos("attempt-1") < pos("settled thing"));
    assert!(
        full.contains("(open, 1 evidence)")
            && full.contains("why: too slow")
            && !full.contains("known")
    );
    for limit in [0, 10, 60, 120, 200] {
        let small = store.digest(limit);
        assert!(small.chars().count() <= limit, "{limit}: {small}");
    }
    assert!(
        store.digest(80).contains("the open claim"),
        "the most useful part survives a small limit"
    );
}

#[test]
fn many_items_are_counted_when_they_do_not_fit() {
    let (_dir, store) = store();
    for i in 0..40 {
        store
            .upsert(
                Kind::Claim,
                &format!("c{i}"),
                "n",
                data(json!({"text": format!("claim number {i}")})),
            )
            .unwrap();
    }
    let digest = store.digest(400);
    assert!(
        digest.chars().count() <= 400 && digest.contains("more)"),
        "{digest}"
    );
    assert_eq!(store.open_claims().lines().count(), 40);
}

#[test]
fn writers_in_several_threads_never_lose_or_duplicate_an_entry() {
    let (_dir, store) = store();
    let store = Arc::new(store);
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..25 {
                    store
                        .upsert(
                            Kind::Claim,
                            &format!("c{}", i % 10 + t * 10),
                            "t",
                            data(json!({"text": format!("v{i}")})),
                        )
                        .unwrap();
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|t| t.join().unwrap());
    let state = store.state();
    assert_eq!((state.entries.len(), state.skipped_lines), (80, 0));
}

#[test]
fn campaign_dir_is_absolute_safe_and_falls_back_to_the_run_id() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_str().unwrap();
    let named = campaign_dir(ws, "../../etc/passwd", "run-1");
    assert!(named.is_absolute(), "{named:?}");
    assert!(
        named.parent().unwrap().ends_with(".loors/research"),
        "a hostile name stays one folder: {named:?}"
    );
    assert!(
        named
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("etc_passwd"),
        "{named:?}"
    );
    assert!(campaign_dir(ws, "  ", "run-1").ends_with("run-1"));
    assert!(campaign_dir(ws, "", "").ends_with("run"));
}

#[tokio::test]
async fn the_current_store_is_visible_inside_its_scope_only() {
    let (_dir, store) = store();
    assert!(current().is_none());
    scope(Arc::new(store), async {
        let inner = current().expect("set");
        // A future joined from the same task sees it too, like a parallel branch does.
        let (a, b) = tokio::join!(async { current().is_some() }, async { current().is_some() });
        assert!(a && b);
        inner
            .upsert(Kind::Claim, "c", "n", data(json!({"text": "x"})))
            .unwrap();
    })
    .await;
    assert!(current().is_none());
}

#[test]
fn kind_names_parse_in_the_forms_people_write() {
    assert_eq!(Kind::parse("dead-end"), Some(Kind::DeadEnd));
    assert_eq!(Kind::parse(" Claim "), Some(Kind::Claim));
    assert_eq!(Kind::parse("nope"), None);
}
