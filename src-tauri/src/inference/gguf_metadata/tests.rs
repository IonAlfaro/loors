use super::*;
use std::collections::HashMap;
use std::io::Write;
#[test]
fn routed_expert_elements_are_checked_and_architecture_scoped() {
    let mut metadata = GgufMetadata {
        architecture: "qwen35moe".into(),
        expert_count: Some(256),
        expert_used_count: Some(8),
        embedding_length: Some(2048),
        expert_feed_forward_length: Some(512),
        ..Default::default()
    };
    assert_eq!(metadata.routed_expert_elements_per_layer(), Some(805306368));
    metadata.expert_feed_forward_length = Some(u64::MAX);
    assert!(metadata.routed_expert_elements_per_layer().is_none());
    metadata.expert_feed_forward_length = Some(512);
    metadata.architecture = "unknown".into();
    assert!(metadata.routed_expert_elements_per_layer().is_none());
}

fn expert_shard_fixture(index: u16, count: u16, suffixes: &[&str]) -> Vec<u8> {
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend((suffixes.len() as u64).to_le_bytes());
    b.extend(8u64.to_le_bytes());
    text(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    text(&mut b, "qwen3moe");
    for (key, value) in [
        ("qwen3moe.block_count", 1u32),
        ("qwen3moe.embedding_length", 32),
        ("qwen3moe.expert_feed_forward_length", 32),
        ("qwen3moe.expert_count", 2),
        ("qwen3moe.expert_used_count", 1),
    ] {
        text(&mut b, key);
        b.extend(4u32.to_le_bytes());
        b.extend(value.to_le_bytes());
    }
    for (key, value) in [("split.no", index), ("split.count", count)] {
        text(&mut b, key);
        b.extend(2u32.to_le_bytes());
        b.extend(value.to_le_bytes());
    }
    for (i, suffix) in suffixes.iter().enumerate() {
        text(&mut b, &format!("blk.0.{suffix}.weight"));
        b.extend(3u32.to_le_bytes());
        for dim in [32u64, 32, 2] {
            b.extend(dim.to_le_bytes());
        }
        b.extend(1u32.to_le_bytes());
        b.extend((i as u64 * 4096).to_le_bytes());
    }
    let aligned = (b.len() + 31) & !31;
    b.resize(aligned + suffixes.len() * 4096, 0);
    b
}

fn shard_with_declared_total(index: u16, suffixes: &[&str], total: i32) -> Vec<u8> {
    let original = expert_shard_fixture(index, 2, suffixes);
    let mut bytes = original[..24].to_vec();
    bytes[16..24].copy_from_slice(&9u64.to_le_bytes());
    text(&mut bytes, "split.tensors.count");
    bytes.extend(5u32.to_le_bytes());
    bytes.extend(total.to_le_bytes());
    // Retain descriptors, but rebuild alignment rather than shifting tensor data.
    let marker = b"split.count";
    let end = original
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap()
        + marker.len()
        + 4
        + 2
        + suffixes
            .iter()
            .map(|suffix| 8 + format!("blk.0.{suffix}.weight").len() + 4 + 24 + 4 + 8)
            .sum::<usize>();
    bytes.extend_from_slice(&original[24..end]);
    let aligned = (bytes.len() + 31) & !31;
    bytes.resize(aligned + suffixes.len() * 4096, 0);
    bytes
}

#[test]
fn split_tensor_total_matches_all_shard_headers() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("model-00001-of-00002.gguf");
    let b = dir.path().join("model-00002-of-00002.gguf");
    for (first, second, valid) in [
        (3, 3, true),
        (4, 4, false),
        (3, 4, false),
        (0, 0, false),
        (-1, -1, false),
    ] {
        std::fs::write(&a, shard_with_declared_total(0, &["ffn_gate_exps"], first)).unwrap();
        std::fs::write(
            &b,
            shard_with_declared_total(1, &["ffn_up_exps", "ffn_down_exps"], second),
        )
        .unwrap();
        assert_eq!(
            aggregate_expert_storage(&a).is_some(),
            valid,
            "totals: {first}, {second}"
        );
    }
}

#[test]
fn secondary_shard_inherits_layout_but_rejects_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("model-00001-of-00002.gguf");
    let b = dir.path().join("model-00002-of-00002.gguf");
    std::fs::write(&a, expert_shard_fixture(0, 2, &["ffn_gate_exps"])).unwrap();
    // Rebuild a secondary header containing only the two split fields.
    let full = expert_shard_fixture(1, 2, &["ffn_up_exps", "ffn_down_exps"]);
    let marker = b"split.no";
    let offset = full
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap()
        - 8;
    let mut minimal = full[..24].to_vec();
    minimal[16..24].copy_from_slice(&2u64.to_le_bytes());
    // Two split fields plus two tensor descriptors; rebuild data alignment.
    let descriptors_end = offset
        + (8 + 8 + 4 + 2)
        + (8 + 11 + 4 + 2)
        + (8 + "blk.0.ffn_up_exps.weight".len() + 4 + 24 + 4 + 8)
        + (8 + "blk.0.ffn_down_exps.weight".len() + 4 + 24 + 4 + 8);
    minimal.extend_from_slice(&full[offset..descriptors_end]);
    let aligned = (minimal.len() + 31) & !31;
    minimal.resize(aligned + 8192, 0);
    std::fs::write(&b, minimal).unwrap();
    assert_eq!(
        aggregate_expert_storage(&a),
        Some(HashMap::from([(0, 12288)]))
    );
    let mut conflict = full;
    let marker = b"qwen3moe.embedding_length";
    let value = conflict
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap()
        + marker.len()
        + 4;
    conflict[value..value + 4].copy_from_slice(&64u32.to_le_bytes());
    std::fs::write(&b, conflict).unwrap();
    assert!(aggregate_expert_storage(&a).is_none());
}

#[test]
fn aggregates_split_experts_and_rejects_duplicate_or_missing_shards() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("model-00001-of-00002.gguf");
    let b = dir.path().join("model-00002-of-00002.gguf");
    std::fs::write(&a, expert_shard_fixture(0, 2, &["ffn_gate_exps"])).unwrap();
    std::fs::write(
        &b,
        expert_shard_fixture(1, 2, &["ffn_up_exps", "ffn_down_exps"]),
    )
    .unwrap();
    assert_eq!(
        aggregate_expert_storage(&a),
        Some(HashMap::from([(0, 12288)]))
    );
    assert_eq!(aggregate_expert_storage(&b), aggregate_expert_storage(&a));
    std::fs::write(
        &b,
        expert_shard_fixture(1, 2, &["ffn_gate_exps", "ffn_down_exps"]),
    )
    .unwrap();
    assert!(aggregate_expert_storage(&a).is_none());
    std::fs::write(
        &b,
        expert_shard_fixture(0, 2, &["ffn_up_exps", "ffn_down_exps"]),
    )
    .unwrap();
    assert!(aggregate_expert_storage(&a).is_none());
    std::fs::remove_file(&b).unwrap();
    assert!(aggregate_expert_storage(&a).is_none());
}

fn text(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}
#[test]
fn parses_architecture_specific_fields_and_skips_tokenizer_arrays() {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&4u64.to_le_bytes());
    text(&mut bytes, "llama.context_length");
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(&4096u32.to_le_bytes());
    text(&mut bytes, "tokenizer.ggml.tokens");
    bytes.extend_from_slice(&9u32.to_le_bytes());
    bytes.extend_from_slice(&8u32.to_le_bytes());
    bytes.extend_from_slice(&2u64.to_le_bytes());
    text(&mut bytes, "a");
    text(&mut bytes, "b");
    text(&mut bytes, "general.architecture");
    bytes.extend_from_slice(&8u32.to_le_bytes());
    text(&mut bytes, "llama");
    text(&mut bytes, "llama.attention.head_count_kv");
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(&8u32.to_le_bytes());
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&bytes).unwrap();
    let metadata = read_metadata(file.path()).unwrap();
    assert_eq!(metadata.context_length, Some(4096));
    assert_eq!(metadata.head_count_kv, Some(8));
    file.as_file().set_len((bytes.len() - 1) as u64).unwrap();
    assert!(read_metadata(file.path()).is_none());
}

#[test]
fn context_storage_checks_tokens_sequences_and_mtp() {
    let mut meta = GgufMetadata {
        architecture: "llama".into(),
        block_count: Some(32),
        embedding_length: Some(4096),
        head_count: Some(32),
        head_count_kv: Some(8),
        uniform_attention: true,
        ..Default::default()
    };
    assert_eq!(
        meta.context_storage_bytes(4096, 1, "f16", "f16"),
        Some(536870912)
    );
    assert_eq!(meta.context_storage_bytes(u64::MAX, 1, "f16", "f16"), None);
    assert_eq!(meta.context_storage_bytes(4096, 0, "f16", "f16"), None);
    meta.nextn_predict_layers = Some(1);
    assert_eq!(meta.context_storage_bytes(4096, 1, "f16", "f16"), None);
}

#[test]
fn estimates_uniform_gqa_cache_with_independent_quantization() {
    let mut meta = GgufMetadata {
        architecture: "llama".into(),
        block_count: Some(32),
        embedding_length: Some(4096),
        head_count: Some(32),
        head_count_kv: Some(8),
        uniform_attention: true,
        ..Default::default()
    };
    assert_eq!(meta.kv_bytes_per_token("f16", "f16"), Some(131072));
    assert_eq!(meta.kv_bytes_per_token("q8_0", "q4_0"), Some(53248));
    assert_eq!(meta.kv_bytes_per_token("unknown", "f16"), None);
    meta.uniform_attention = false;
    assert_eq!(meta.kv_bytes_per_token("f16", "f16"), None);
    meta.uniform_attention = true;
    meta.architecture = "qwen35".into();
    assert_eq!(meta.kv_bytes_per_token("f16", "f16"), None);
}

#[test]
fn recurrent_state_is_fixed_per_sequence_and_checked() {
    assert_eq!(qwen_recurrent_bytes(6, 4, 4096, 128, 16), Some(13_172_736));
    assert_eq!(qwen_recurrent_bytes(6, 0, 4096, 128, 16), None);
    assert_eq!(qwen_recurrent_bytes(u64::MAX, 4, 4096, 128, 16), None);
}

#[test]
fn hybrid_attention_layout_prefers_explicit_flags_and_rejects_mtp() {
    fn hybrid_header(layout: Option<&[u8]>, nextn: u32) -> Vec<u8> {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&(12u64 + u64::from(layout.is_some())).to_le_bytes());
        text(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        text(&mut bytes, "qwen35");
        for (key, value) in [
            ("block_count", 8u32),
            ("embedding_length", 4096),
            ("attention.head_count", 32),
            ("attention.head_count_kv", 8),
            ("attention.key_length", 128),
            ("full_attention_interval", 4),
            ("nextn_predict_layers", nextn),
            ("ssm.conv_kernel", 4),
            ("ssm.inner_size", 4096),
            ("ssm.state_size", 128),
            ("ssm.group_count", 16),
        ] {
            text(&mut bytes, &format!("qwen35.{key}"));
            bytes.extend_from_slice(&4u32.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        if let Some(layout) = layout {
            text(&mut bytes, "qwen35.attention.recurrent_layers");
            bytes.extend_from_slice(&9u32.to_le_bytes());
            bytes.extend_from_slice(&7u32.to_le_bytes());
            bytes.extend_from_slice(&(layout.len() as u64).to_le_bytes());
            bytes.extend_from_slice(layout);
        }
        bytes
    }
    let read = |layout: Option<&[u8]>, nextn| {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&hybrid_header(layout, nextn)).unwrap();
        read_metadata(file.path()).unwrap()
    };
    let meta = read(None, 0);
    assert_eq!(meta.hybrid_attention_layers, Some(2));
    assert_eq!(meta.recurrent_bytes_per_sequence, Some(13_172_736));
    assert_eq!(meta.nextn_predict_layers, None);
    let mtp = read(None, 1);
    assert_eq!(mtp.nextn_predict_layers, Some(1));
    assert_eq!(mtp.recurrent_bytes_per_sequence, None);
    assert_eq!(
        meta.hybrid_attention_kv_bytes_per_token("f16", "f16"),
        Some(8192)
    );
    assert_eq!(meta.kv_bytes_per_token("f16", "f16"), None);
    assert_eq!(
        read(Some(&[0, 1, 0, 1, 0, 1, 1, 1]), 0).hybrid_attention_layers,
        Some(3)
    );
    assert_eq!(read(Some(&[0, 1]), 0).hybrid_attention_layers, None);
    assert_eq!(
        read(Some(&[0, 1, 0, 1, 0, 1, 1, 2]), 0).hybrid_attention_layers,
        None
    );
    assert_eq!(read(None, 1).hybrid_attention_layers, None);
    // With an MTP head the exact estimate stays unknown, but the upper bound is still given.
    assert_eq!(meta.approx_attention_layers, None);
    let bound = read(None, 1);
    assert_eq!(bound.approx_attention_layers, Some(2));
    assert_eq!(bound.approx_kv_bytes_per_token("f16", "f16"), Some(8192));
    assert!(bound.approx_recurrent_bytes_per_sequence.is_some());
}

#[test]
fn reads_architecture_scoped_expert_counts() {
    let read = |total: u32, used: u32| {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&4u64.to_le_bytes());
        text(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        text(&mut bytes, "qwen35moe");
        for (key, value) in [
            ("qwen35moe.expert_count", total),
            ("qwen35moe.expert_used_count", used),
            ("llama.expert_count", 999),
        ] {
            text(&mut bytes, key);
            bytes.extend_from_slice(&4u32.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        read_metadata(file.path()).unwrap()
    };
    let valid = read(256, 8);
    assert_eq!(valid.expert_count, Some(256));
    assert_eq!(valid.expert_used_count, Some(8));
    assert_eq!(read(8, 9).expert_used_count, None);
    assert_eq!(read(8, 0).expert_used_count, None);
    assert_eq!(read(0, 1).expert_used_count, None);
}

#[test]
fn rejects_excessive_metadata_counts() {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&(MAX_FIELDS + 1).to_le_bytes());
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&bytes).unwrap();
    assert!(read_metadata(file.path()).is_none());
}

#[test]
fn an_unknown_architecture_gets_an_upper_bound_from_its_own_layout_keys() {
    let meta = GgufMetadata {
        architecture: "qwen4exp".into(),
        block_count: Some(41),
        head_count: Some(16),
        head_count_kv: Some(2),
        key_length: Some(256),
        value_length: Some(256),
        approx_attention_layers: Some(10),
        uniform_attention: true,
        ..Default::default()
    };
    // The exact estimates stay unknown for it; only the display bound exists.
    assert_eq!(meta.kv_bytes_per_token("f16", "f16"), None);
    assert_eq!(meta.hybrid_attention_kv_bytes_per_token("f16", "f16"), None);
    // 10 layers x 2 KV heads x (256 + 256) elements x 2 bytes.
    assert_eq!(meta.approx_kv_bytes_per_token("f16", "f16"), Some(20480));
    assert!(meta.approx_kv_bytes_per_token("q8_0", "q8_0") < Some(20480));
    let without_layers = GgufMetadata {
        approx_attention_layers: None,
        ..meta
    };
    assert_eq!(without_layers.approx_kv_bytes_per_token("f16", "f16"), None);
}

#[test]
fn nemochonk_counts_attention_and_indexer_kv_before_loading() {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    bytes.extend(6u64.to_le_bytes());
    text(&mut bytes, "general.architecture");
    bytes.extend(8u32.to_le_bytes());
    text(&mut bytes, "nemochonk");
    for (key, value) in [
        ("block_count", 40u32),
        ("attention.key_length", 256),
        ("attention.value_length", 256),
        ("attention.indexer.key_length", 128),
    ] {
        text(&mut bytes, &format!("nemochonk.{key}"));
        bytes.extend(4u32.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    text(&mut bytes, "nemochonk.attention.head_count_kv");
    bytes.extend(9u32.to_le_bytes());
    bytes.extend(5u32.to_le_bytes());
    bytes.extend(40u64.to_le_bytes());
    for layer in 0..40 {
        bytes.extend(i32::from(layer % 5 == 3).to_le_bytes());
    }

    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&bytes).unwrap();
    let metadata = read_metadata(file.path()).unwrap();
    assert_eq!(metadata.hybrid_attention_layers, Some(8));
    let kv = metadata.hybrid_attention_kv_bytes_per_token("q8_0", "q8_0");
    assert_eq!(kv.map(|bytes| bytes * 262144), Some(1360 * 1024 * 1024));
    assert_eq!(metadata.recurrent_bytes_per_sequence, None);
}
