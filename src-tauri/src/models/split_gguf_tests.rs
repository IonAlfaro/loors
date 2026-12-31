//! Models in several files, partial downloads and catalogue filters.

use super::*;
use sha2::Sha256;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::Digest;
use std::io::Write;
#[test]
fn hf_catalog_filters_by_task_not_gguf_format() {
    for (task, expected) in [
        ("text-generation", true),
        ("image-text-to-text", true),
        ("conversational", true),
        ("image-to-image", false),
        ("text-to-speech", false),
        ("automatic-speech-recognition", false),
        ("feature-extraction", false),
        ("text-to-image", false),
        ("audio-to-audio", false),
    ] {
        let model: HfApiModel = serde_json::from_value(serde_json::json!({
            "id": "owner/model-GGUF",
            "pipeline_tag": task,
            "tags": ["gguf", "llama.cpp", "text-generation"],
        }))
        .unwrap();
        assert_eq!(is_hf_chat_candidate(&model), expected, "{task}");
    }
}

#[test]
fn hf_catalog_requires_positive_evidence_for_missing_task() {
    for (metadata, expected) in [
        (
            serde_json::json!({"tags": ["gguf", "text-generation"]}),
            true,
        ),
        (
            serde_json::json!({"pipeline_tag": null, "tags": ["image-text-to-text"]}),
            true,
        ),
        (
            serde_json::json!({"pipeline_tag": "", "tags": ["text-generation"]}),
            true,
        ),
        (serde_json::json!({"tags": ["gguf", "llama.cpp"]}), false),
        (
            serde_json::json!({"tags": ["gguf", "text-to-speech"]}),
            false,
        ),
        (serde_json::json!({"tags": null}), false),
        (serde_json::json!({}), false),
    ] {
        let mut metadata = metadata;
        metadata["id"] = serde_json::json!("owner/model-GGUF");
        let model: HfApiModel = serde_json::from_value(metadata).unwrap();
        assert_eq!(is_hf_chat_candidate(&model), expected);
    }
}

#[test]
fn model_use_identity_groups_shards_but_not_other_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("revision-a");
    let b = dir.path().join("revision-b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let first = a.join("model-00001-of-00002.gguf");
    let second = a.join("model-00002-of-00002.gguf");
    assert_eq!(
        model_use_key(&first).unwrap(),
        model_use_key(&second).unwrap()
    );
    assert_ne!(
        model_use_key(&first).unwrap(),
        model_use_key(&b.join(first.file_name().unwrap())).unwrap()
    );
    assert_ne!(
        model_use_key(&first).unwrap(),
        model_use_key(&a.join("mmproj.gguf")).unwrap()
    );
}

#[test]
fn invalid_numeric_shards_and_mixed_extensions_are_not_models() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "model-00000-of-00002.gguf",
        "model-00003-of-00002.gguf",
        "model-00001-of-00001.gguf",
        "model-1-of-2.gguf",
    ] {
        let path = dir.path().join(name);
        fs::write(&path, b"a").unwrap();
        assert_eq!(gguf_weight_bytes(&path), None);
        assert!(complete_gguf_groups(vec![file(name, 1)]).is_empty());
    }
    let groups = complete_gguf_groups(vec![
        file("model-00001-of-00002.gguf", 1),
        file("model-00002-of-00002.GGUF", 1),
        file("model-00001-of-00002.Gguf", 1),
        file("model-00002-of-00002.Gguf", 1),
        file("ordinary-model.gguf", 1),
    ]);
    assert_eq!(groups.len(), 2);
    assert!(
        groups
            .iter()
            .any(|group| group.len() == 2
                && group.iter().all(|part| part.filename.ends_with(".Gguf")))
    );
}

#[test]
fn local_weight_size_counts_complete_sets_from_any_shard() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("model-00001-of-00002.gguf");
    let second = dir.path().join("model-00002-of-00002.gguf");
    fs::write(&first, b"abc").unwrap();
    assert_eq!(gguf_weight_bytes(&first), None);
    fs::write(&second, b"defg").unwrap();
    assert_eq!(gguf_weight_bytes(&first), Some(7));
    assert_eq!(gguf_weight_bytes(&second), Some(7));
    fs::write(&second, b"").unwrap();
    assert_eq!(gguf_weight_bytes(&first), None);
}

#[test]
fn partial_cleanup_selects_only_managed_resume_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let revision = root.join("owner/repo").join("a".repeat(40));
    fs::create_dir_all(&revision).unwrap();
    let partial = revision.join(format!(".gguf-resume-{}.part", "b".repeat(64)));
    fs::write(&partial, b"abc").unwrap();
    fs::write(revision.join("model.gguf"), b"abcd").unwrap();
    fs::write(revision.join("unrelated.part"), b"x").unwrap();
    fs::write(
        root.join(format!(".gguf-resume-{}.part", "b".repeat(64))),
        b"x",
    )
    .unwrap();
    let found = collect_persistent_partials(&root).unwrap();
    assert_eq!(found, vec![(partial, 3)]);
    assert_eq!(
        partial_stats(&found).unwrap(),
        PartialDownloadStats { files: 1, bytes: 3 }
    );
}

#[tokio::test]
async fn persistent_staging_reopens_and_hashes_saved_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("model.gguf");
    let hash = format!("{:x}", Sha256::digest(b"abcdef"));
    let mut staging = GgufStaging::open(&dest, Some((6, &hash))).unwrap();
    staging.file.write_all(b"abc").unwrap();
    drop(staging);
    let mut staging = GgufStaging::open(&dest, Some((6, &hash))).unwrap();
    let (mut hasher, count) = hash_partial(&mut staging.file, &AtomicBool::new(false), &|_| {})
        .await
        .unwrap();
    assert_eq!(count, 3);
    staging.file.write_all(b"def").unwrap();
    hasher.update(b"def");
    assert_eq!(format!("{:x}", hasher.finalize()), hash);
    staging.publish(&dest).unwrap();
    assert_eq!(fs::read(dest).unwrap(), b"abcdef");
}

#[test]
fn model_file_locks_exclude_writers_and_release_on_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model.lock");
    let reader = open_model_lock(&path, false).unwrap();
    let second_reader = open_model_lock(&path, false).unwrap();
    assert!(open_model_lock(&path, true).is_err());
    drop(reader);
    drop(second_reader);
    let writer = open_model_lock(&path, true).unwrap();
    assert!(open_model_lock(&path, false).is_err());
    assert!(open_model_lock(&path, true).is_err());
    drop(writer);
    assert!(open_model_lock(&path, true).is_ok());
}

#[test]
fn resume_requires_exact_remaining_range() {
    assert!(valid_resume_range("bytes 40-99/100", 40, 100));
    for header in [
        "bytes 39-99/100",
        "bytes 40-98/100",
        "bytes 40-99/101",
        "bytes 40-99/*",
        "",
    ] {
        assert!(!valid_resume_range(header, 40, 100));
    }
    assert!(!valid_resume_range("bytes 0-99/100", 0, 100));
    assert!(!valid_resume_range("bytes 100-99/100", 100, 100));
}

#[test]
fn retry_policy_excludes_permanent_errors_and_rate_limits() {
    for code in [408, 500, 502, 503, 504] {
        assert!(retryable_download_status(
            reqwest::StatusCode::from_u16(code).unwrap()
        ));
    }
    for code in [200, 400, 401, 403, 404, 429] {
        assert!(!retryable_download_status(
            reqwest::StatusCode::from_u16(code).unwrap()
        ));
    }
}

#[test]
fn transfer_reservations_cover_shard_aliases_and_release_on_drop() {
    let first = TransferReservation::acquire(
        "test-owner/reservation-test",
        "Q4/model-00001-of-00002.gguf",
    )
    .unwrap();
    assert!(TransferReservation::acquire(
        "TEST-OWNER/reservation-test",
        "q4/model-00002-of-00002.gguf"
    )
    .is_err());
    let other =
        TransferReservation::acquire("test-owner/reservation-test", "Q8/model.gguf").unwrap();
    drop(first);
    assert!(TransferReservation::acquire(
        "test-owner/reservation-test",
        "Q4/model-00002-of-00002.gguf"
    )
    .is_ok());
    drop(other);
}

#[test]
fn pause_flag_is_per_download_and_reports_missing_downloads() {
    let manager = ModelDownloadManager::default();
    let a = manager.register("test-owner/pause-a", "a.gguf").unwrap();
    let b = manager.register("test-owner/pause-b", "b.gguf").unwrap();
    assert!(manager.set_paused("test-owner/pause-a", "a.gguf", true));
    assert!(a.pause.load(Ordering::SeqCst));
    assert!(!b.pause.load(Ordering::SeqCst));
    assert!(manager.set_paused("test-owner/pause-a", "a.gguf", false));
    assert!(!a.pause.load(Ordering::SeqCst));
    assert!(!manager.set_paused("test-owner/missing", "x.gguf", true));
}

#[test]
fn download_url_encodes_segments_and_rejects_invalid_paths() {
    let revision = "a".repeat(40);
    let url = hf_download_url("owner/repo", &revision, "Q4/model test.gguf").unwrap();
    assert_eq!(
        url.path(),
        format!("/owner/repo/resolve/{revision}/Q4/model%20test.gguf")
    );
    assert!(hf_download_url("owner/repo", &revision, "../model.gguf").is_err());
    assert!(hf_download_url("owner/repo", "main", "model.gguf").is_err());
    assert!(hf_download_url("owner/repo", &revision, "model#test.gguf").is_err());
}

fn file(name: &str, size: u64) -> HfGgufFile {
    HfGgufFile {
        filename: name.into(),
        size_bytes: size,
        download_url: String::new(),
        sha256: None,
    }
}

#[tokio::test]
async fn cached_gguf_requires_matching_size_and_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model.gguf");
    fs::write(&path, b"abc").unwrap();
    let hash = format!("{:x}", Sha256::digest(b"abc"));
    let cancel = AtomicBool::new(false);
    assert!(verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
        .await
        .unwrap());
    assert!(!verify_cached_gguf(&path, 4, &hash, &cancel, &|_| {})
        .await
        .unwrap());
    fs::write(&path, b"abd").unwrap();
    assert!(!verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
        .await
        .unwrap());
    cancel.store(true, Ordering::SeqCst);
    assert!(verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
        .await
        .is_err());
}

#[test]
fn projectors_are_classified_and_retained_for_download() {
    assert!(is_gguf_projector("vision/mmproj-F16.gguf"));
    assert!(is_gguf_projector("model-mmproj.gguf"));
    assert!(is_gguf_projector("model-mmproj-F16.gguf"));
    assert!(!is_gguf_projector("not-mmprojector.gguf"));
    assert!(!is_gguf_projector("model-Q4_K_M.gguf"));
    assert!(is_local_gguf_projector("renamed.gguf", Some("clip")));
    assert!(is_local_gguf_projector("mmproj-F16.gguf", None));
    assert!(!is_local_gguf_projector("mmproj-F16.gguf", Some("llama")));
    assert!(!is_local_gguf_projector("model-Q4_K_M.gguf", None));
    let groups = complete_gguf_groups(vec![file("mmproj-F16.gguf", 10), file("model.gguf", 20)]);
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().any(|g| is_gguf_projector(&g[0].filename)));
}

#[test]
fn a_model_brings_the_projector_of_its_repository() {
    let pick = |names: &[&str], model: &str| {
        let files: Vec<_> = names.iter().map(|name| file(name, 10)).collect();
        projectors_for(&files, model)
            .first()
            .map(|found| found.filename.clone())
    };
    // The names real repositories use.
    let unsloth = ["mmproj-BF16.gguf", "mmproj-F16.gguf", "mmproj-F32.gguf"];
    let f16 = Some("mmproj-F16.gguf".to_string());
    assert_eq!(pick(&unsloth, "gemma-3-4b-it-Q4_K_M.gguf"), f16);
    assert_eq!(
        pick(&unsloth, "UD-Q4/gemma-3-UD-Q4-00001-of-00002.gguf"),
        f16
    );
    assert_eq!(
        pick(
            &[
                "Qwen2.5-VL-7B.mmproj-Q8_0.gguf",
                "Qwen2.5-VL-7B.mmproj-f16.gguf"
            ],
            "Qwen2.5-VL-7B.Q4_K_M.gguf"
        )
        .as_deref(),
        Some("Qwen2.5-VL-7B.mmproj-f16.gguf")
    );
    // Several models in one repository: only the projector that names the model.
    let several = ["mmproj-gemma-3-4b-f16.gguf", "mmproj-gemma-3-27b-f16.gguf"];
    assert_eq!(
        pick(&several, "gemma-3-27b-Q4_K_M.gguf").as_deref(),
        Some("mmproj-gemma-3-27b-f16.gguf")
    );
    assert_eq!(pick(&several, "gemma-3-12b-Q4_K_M.gguf"), None);
    // One that names something else is still the only one there is.
    assert_eq!(
        pick(&["mmproj-pixtral-f16.gguf"], "mistral-Q4.gguf").as_deref(),
        Some("mmproj-pixtral-f16.gguf")
    );
    // Not where loading would find it, or no projector at all.
    assert_eq!(pick(&["other/mmproj-F16.gguf"], "model-Q4.gguf"), None);
    assert_eq!(pick(&["model-Q8.gguf"], "model-Q4.gguf"), None);
}

/// Resolves the projector of real repositories, without downloading any model.
#[tokio::test]
#[ignore = "needs the network"]
async fn real_repositories_offer_their_projector() {
    for (repo, model, expected) in [
        (
            "unsloth/gemma-3-4b-it-GGUF",
            "gemma-3-4b-it-Q4_K_M.gguf",
            "mmproj-F16.gguf",
        ),
        (
            "ggml-org/SmolVLM2-2.2B-Instruct-GGUF",
            "SmolVLM2-2.2B-Instruct-Q4_K_M.gguf",
            "mmproj-SmolVLM2-2.2B-Instruct-f16.gguf",
        ),
    ] {
        let revision = resolve_hf_revision(repo).await.unwrap();
        let files = list_hf_raw_gguf_files(repo, &revision).await.unwrap();
        assert_eq!(projectors_for(&files, model)[0].filename, expected);
    }
}

#[test]
fn groups_complete_shards_in_order_and_keeps_single_files() {
    let groups = complete_gguf_groups(vec![
        file("q4/model-00002-of-00002.gguf", 20),
        file("q4/model-00001-of-00002.gguf", 30),
        file("single.gguf", 10),
        file("q8/model-00001-of-00002.gguf", 40),
    ]);
    assert_eq!(groups.len(), 2);
    let split = groups.iter().find(|g| g.len() == 2).unwrap();
    assert_eq!(split[0].filename, "q4/model-00001-of-00002.gguf");
    assert_eq!(split.iter().map(|f| f.size_bytes).sum::<u64>(), 50);
}

#[test]
fn download_keys_serialize_case_aliases_and_shards() {
    assert_eq!(
        ModelDownloadManager::key("Owner/Repo", "Q4/Model-00002-of-00002.GGUF"),
        ModelDownloadManager::key("owner/repo", "q4/model-00001-of-00002.gguf")
    );
    assert_ne!(
        ModelDownloadManager::key("owner/repo", "q4/model.gguf"),
        ModelDownloadManager::key("owner/repo", "q8/model.gguf")
    );
}

#[test]
fn rejects_empty_and_overflowing_shard_sets() {
    assert!(complete_gguf_groups(vec![
        file("model-00001-of-00002.gguf", 0),
        file("model-00002-of-00002.gguf", 10),
    ])
    .is_empty());
    assert!(complete_gguf_groups(vec![
        file("model-00001-of-00002.gguf", u64::MAX),
        file("model-00002-of-00002.gguf", 1),
    ])
    .is_empty());
    assert!(split_gguf_name("-00001-of-00002.gguf").is_none());
}

#[test]
fn duplicate_shards_do_not_form_complete_group() {
    assert!(complete_gguf_groups(vec![
        file("model-00001-of-00002.gguf", 10),
        file("model-00001-of-00002.gguf", 10),
    ])
    .is_empty());
}
