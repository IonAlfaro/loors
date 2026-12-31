//! Shared notebooks and the report made from them.

use super::*;
use serde_json::json;
use serde_json::{Map, Value};

fn data(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

#[test]
fn writers_at_the_same_time_get_different_keys_and_keep_each_others_entries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("r"));
    std::thread::scope(|scope| {
        for n in 0..8 {
            let store = &store;
            scope.spawn(move || {
                store
                    .record(
                        Kind::Claim,
                        None,
                        "agent",
                        data(json!({"text": format!("claim {n}")})),
                    )
                    .unwrap();
            });
        }
    });
    assert_eq!(store.state().of_kind(Kind::Claim).count(), 8);
}

#[test]
fn evidence_is_saved_under_the_claim_it_was_looked_up_by() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("r"));
    store
        .record(Kind::Claim, Some("c1"), "a", data(json!({"text": "t"})))
        .unwrap();
    store
        .record(
            Kind::Evidence,
            None,
            "a",
            data(json!({"claim": " c1 ", "text": "found"})),
        )
        .unwrap();
    assert!(store.digest(2000).contains("(open, 1 evidence)"));
}

#[test]
fn parallel_attempts_count_as_one_round_scored_by_the_best() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("r"));
    for (key, iteration, value) in [
        ("check#1.1", 1, 0.2),
        ("check#1.2", 1, 0.6),
        ("check#1.3", 1, 0.4),
        ("check#2.1", 2, 0.5),
        ("check#2.2", 2, 0.3),
    ] {
        store
            .upsert(
                Kind::Score,
                key,
                "check",
                data(json!({"value": value, "iteration": iteration})),
            )
            .unwrap();
    }
    // An older log without `iteration`: each score is a round of its own.
    store
        .upsert(Kind::Score, "old#1", "check", data(json!({"value": 0.1})))
        .unwrap();
    store
        .upsert(Kind::Score, "old#2", "check", data(json!({"value": 0.2})))
        .unwrap();
    assert_eq!(store.scores(), vec![0.6, 0.5, 0.1, 0.2]);
}

#[test]
fn the_notebook_becomes_a_report_with_a_section_for_what_there_is() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("r"));
    assert_eq!(
        store.report("Empty")["sections"].as_array().unwrap().len(),
        1,
        "only the summary when nothing is recorded"
    );
    store
        .record(
            Kind::Claim,
            Some("c1"),
            "t",
            data(json!({"text": "n is prime"})),
        )
        .unwrap();
    store
        .record(
            Kind::Evidence,
            None,
            "t",
            data(json!({"claim": "c1", "text": "checked to 1e6", "stance": "supports"})),
        )
        .unwrap();
    store
        .record(
            Kind::DeadEnd,
            None,
            "t",
            data(json!({"text": "trial division", "why": "too slow"})),
        )
        .unwrap();
    store
        .record(
            Kind::Source,
            Some("s1"),
            "t",
            data(json!({"url": "https://a.org/x"})),
        )
        .unwrap();
    store
        .upsert(
            Kind::Score,
            "check#1",
            "v",
            data(json!({"value": 0.5, "verdict": "pass"})),
        )
        .unwrap();
    let report = store.report("Primes");
    assert_eq!(report["title"], "Primes");
    let headings: Vec<&str> = report["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["heading"].as_str().unwrap())
        .collect();
    assert_eq!(
        headings,
        [
            "Summary",
            "Claims",
            "Evidence",
            "Sources",
            "Dead ends",
            "Scores"
        ]
    );
    let claims = &report["sections"][1]["table"];
    assert_eq!(claims["rows"][0], json!(["c1", "open", "n is prime", "1"]));
    assert_eq!(
        report["sections"][4]["paragraphs"][0],
        "trial division (dropped because: too slow)"
    );
    assert_eq!(
        report["sections"][5]["table"]["rows"][0],
        json!(["check#1", "0.5", "pass"])
    );
}
