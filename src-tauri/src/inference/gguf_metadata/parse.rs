//! What a GGUF header says about a model: layers, experts, cache size and sizes on disk.

#[cfg(test)]
use super::header::model_file_storage_bytes;
use super::header::{
    read_expert_descriptors, scalar_width, ExpertShape, GgufMetadata, Header, MAX_ARRAY_ITEMS,
    MAX_FIELDS, MAX_HEADER,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

#[cfg(test)]
#[test]
pub(super) fn model_storage_counts_all_shards_and_rejects_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("model-00001-of-00002.gguf");
    let b = dir.path().join("model-00002-of-00002.gguf");
    std::fs::write(&a, [0u8; 12]).unwrap();
    assert_eq!(model_file_storage_bytes(&a), None);
    std::fs::write(&b, [0u8; 20]).unwrap();
    assert_eq!(model_file_storage_bytes(&a), Some(32));
    assert_eq!(model_file_storage_bytes(&b), Some(32));
    std::fs::write(&b, []).unwrap();
    assert_eq!(model_file_storage_bytes(&a), None);
}

/// Validate shard identity and architecture dimensions before aggregating tensors.
pub(super) fn same_expert_layout(first: &GgufMetadata, metadata: &GgufMetadata) -> bool {
    metadata.architecture == first.architecture
        && metadata.nextn_predict_layers == first.nextn_predict_layers
        && metadata.block_count == first.block_count
        && metadata.embedding_length == first.embedding_length
        && metadata.expert_count == first.expert_count
        && metadata.expert_used_count == first.expert_used_count
        && metadata.expert_feed_forward_length == first.expert_feed_forward_length
}

pub(in super::super) fn read_metadata(path: &Path) -> Option<GgufMetadata> {
    read_metadata_inner(path, false, None)
}

/// The header fields the loader keeps, with the bookkeeping needed to validate them.
pub(super) struct ParsedFields {
    pub(super) architecture: Option<String>,
    pub(super) alignment: Option<u64>,
    pub(super) values: HashMap<String, u64>,
    pub(super) seen: std::collections::HashSet<String>,
    pub(super) recurrent_layouts: HashMap<String, (u64, u64)>,
}

/// Walks the key/value section, keeping the fields that size memory use and skipping the rest.
/// Any duplicate or malformed field of interest rejects the whole file.
pub(super) fn read_header_fields(header: &mut Header, fields: u64) -> Option<ParsedFields> {
    let mut architecture = None;
    // GGUF data alignment belongs to each individual file. An omitted
    // general.alignment key means the format's default, not the first shard's value.
    let mut alignment = Some(32u64);
    let mut values = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut recurrent_layouts = HashMap::new();
    for _ in 0..fields {
        let key = header.text()?;
        let ty = header.u32()?;
        if key == "split.tensors.count" {
            if !seen.insert(key.clone()) {
                return None;
            }
            let total = match ty {
                5 => u64::try_from(header.u32()? as i32).ok()?,
                0 | 2 | 4 | 10 => header.unsigned(ty)?,
                _ => return None,
            };
            if total == 0 {
                return None;
            }
            values.insert(key, total);
        } else if matches!(key.as_str(), "split.no" | "split.count") {
            if !seen.insert(key.clone()) {
                return None;
            }
            if matches!(ty, 0 | 2 | 4 | 10) {
                values.insert(key, header.unsigned(ty)?);
            } else {
                header.skip_value(ty)?;
            }
        } else if key == "general.alignment" {
            if !seen.insert(key) {
                return None;
            }
            if ty == 4 {
                alignment = Some(header.u32()? as u64);
            } else {
                header.skip_value(ty)?;
                alignment = None;
            }
        } else if key == "general.architecture" {
            if ty != 8 || architecture.is_some() {
                return None;
            }
            architecture = Some(header.text()?);
        } else if key == "nemochonk.attention.head_count_kv" && ty == 9 {
            if !seen.insert(key.clone()) {
                return None;
            }
            let element = header.u32()?;
            let count = header.u64()?;
            if count > MAX_ARRAY_ITEMS {
                return None;
            }
            if matches!(element, 4 | 5) {
                let mut attention_layers = 0;
                let mut valid = true;
                for _ in 0..count {
                    match header.u32()? {
                        0 => {}
                        1 => attention_layers += 1,
                        _ => valid = false,
                    }
                }
                if valid {
                    recurrent_layouts.insert(key, (count, attention_layers));
                }
            } else {
                let width = scalar_width(element)?;
                header.skip(width.checked_mul(count)?)?;
            }
        } else if key
            .split_once('.')
            .is_some_and(|(_, suffix)| suffix == "attention.recurrent_layers")
        {
            if !seen.insert(key.clone()) {
                return None;
            }
            if ty == 9 {
                let element = header.u32()?;
                let count = header.u64()?;
                if count > MAX_ARRAY_ITEMS {
                    return None;
                }
                if element == 7 {
                    let mut full = 0u64;
                    let mut valid = true;
                    for _ in 0..count {
                        match header.read::<1>()?[0] {
                            0 => full += 1,
                            1 => {}
                            _ => valid = false,
                        }
                    }
                    if valid {
                        recurrent_layouts.insert(key, (count, full));
                    }
                } else if let Some(width) = scalar_width(element) {
                    header.skip(width.checked_mul(count)?)?;
                } else if element == 8 {
                    for _ in 0..count {
                        header.skip_string()?;
                    }
                } else {
                    return None;
                }
            } else {
                header.skip_value(ty)?;
            }
        } else if matches!(
            key.split_once('.').map(|(_, suffix)| suffix),
            Some(
                "context_length"
                    | "block_count"
                    | "embedding_length"
                    | "attention.head_count"
                    | "attention.head_count_kv"
                    | "attention.key_length"
                    | "attention.indexer.key_length"
                    | "attention.value_length"
                    | "full_attention_interval"
                    | "nextn_predict_layers"
                    | "expert_count"
                    | "expert_used_count"
                    | "expert_feed_forward_length"
                    | "ssm.conv_kernel"
                    | "ssm.inner_size"
                    | "ssm.state_size"
                    | "ssm.group_count"
            )
        ) {
            if !seen.insert(key.clone()) {
                return None;
            }
            if matches!(ty, 0 | 2 | 4 | 10) {
                values.insert(key, header.unsigned(ty)?);
            } else {
                header.skip_value(ty)?;
            }
        } else {
            header.skip_value(ty)?;
        }
    }
    Some(ParsedFields {
        architecture,
        alignment,
        values,
        seen,
        recurrent_layouts,
    })
}

pub(super) fn read_metadata_inner(
    path: &Path,
    analyze_experts: bool,
    base: Option<&GgufMetadata>,
) -> Option<GgufMetadata> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut header = Header {
        reader: BufReader::new(file),
        remaining: len.min(MAX_HEADER),
    };
    if &header.read::<4>()? != b"GGUF" {
        return None;
    }
    if !matches!(header.u32()?, 2 | 3) {
        return None;
    }
    let tensor_count = header.u64()?;
    let fields = header.u64()?;
    if fields > MAX_FIELDS {
        return None;
    }
    let ParsedFields {
        architecture,
        alignment,
        mut values,
        seen,
        recurrent_layouts,
    } = read_header_fields(&mut header, fields)?;
    let architecture = architecture.or_else(|| base.map(|m| m.architecture.clone()))?;
    if let Some(base) = base {
        if architecture != base.architecture {
            return None;
        }
        for (suffix, inherited) in [
            ("block_count", base.block_count),
            ("embedding_length", base.embedding_length),
            ("expert_count", base.expert_count),
            ("expert_used_count", base.expert_used_count),
            (
                "expert_feed_forward_length",
                base.expert_feed_forward_length,
            ),
            ("nextn_predict_layers", base.nextn_predict_layers),
        ] {
            let key = format!("{architecture}.{suffix}");
            if !seen.contains(&key) {
                if let Some(value) = inherited {
                    values.insert(key, value);
                }
            } else if values.get(&key).copied().filter(|v| *v > 0) != inherited
                || !values.contains_key(&key)
            {
                return None;
            }
        }
    }
    if architecture.is_empty() {
        return None;
    }
    let get = |suffix: &str| {
        values
            .get(&format!("{architecture}.{suffix}"))
            .copied()
            .filter(|n| *n > 0)
    };
    let nemochonk_indexer_key_length = (|| {
        if architecture != "nemochonk" || get("nextn_predict_layers").is_some() {
            return None;
        }
        get("attention.indexer.key_length")
    })();
    let hybrid_attention_layers = (|| {
        if architecture == "nemochonk" {
            nemochonk_indexer_key_length?;
            let &(count, full) = recurrent_layouts.get("nemochonk.attention.head_count_kv")?;
            return (count == get("block_count")? && full > 0).then_some(full);
        }
        if !matches!(architecture.as_str(), "qwen3next" | "qwen35" | "qwen35moe") {
            return None;
        }
        let layers = get("block_count")?;
        if layers > MAX_ARRAY_ITEMS {
            return None;
        }
        // MTP layouts can include extra prediction layers. Do not guess their
        // contribution without accounting for the runtime's MTP configuration.
        let nextn = format!("{architecture}.nextn_predict_layers");
        if seen.contains(&nextn) && values.get(&nextn) != Some(&0) {
            return None;
        }
        let layout = format!("{architecture}.attention.recurrent_layers");
        if seen.contains(&layout) {
            let &(count, full) = recurrent_layouts.get(&layout)?;
            return (count == layers && full > 0).then_some(full);
        }
        let interval = format!("{architecture}.full_attention_interval");
        let interval = if seen.contains(&interval) {
            get("full_attention_interval")?
        } else {
            4
        };
        let full = layers.checked_div(interval)?;
        (full > 0).then_some(full)
    })();
    let recurrent_bytes_per_sequence = (|| {
        if architecture == "nemochonk" {
            return None;
        }
        let layers = get("block_count")?.checked_sub(hybrid_attention_layers?)?;
        if layers == 0 {
            return None;
        }
        qwen_recurrent_bytes(
            layers,
            get("ssm.conv_kernel")?,
            get("ssm.inner_size")?,
            get("ssm.state_size")?,
            get("ssm.group_count")?,
        )
    })();
    // A known layout the exact estimate declined (an MTP head, say) still gets the upper bound.
    let approx_attention_layers = if hybrid_attention_layers.is_some() {
        None
    } else {
        (|| {
            let layers = get("block_count")?;
            if layers > MAX_ARRAY_ITEMS {
                return None;
            }
            let layout = format!("{architecture}.attention.recurrent_layers");
            if seen.contains(&layout) {
                let &(count, full) = recurrent_layouts.get(&layout)?;
                return (count == layers && full > 0).then_some(full);
            }
            let interval = format!("{architecture}.full_attention_interval");
            if seen.contains(&interval) {
                let full = layers.checked_div(get("full_attention_interval")?)?;
                return (full > 0).then_some(full);
            }
            Some(layers)
        })()
    };
    let approx_recurrent_bytes_per_sequence = (|| {
        let layers = get("block_count")?.checked_sub(approx_attention_layers?)?;
        qwen_recurrent_bytes(
            layers,
            get("ssm.conv_kernel")?,
            get("ssm.inner_size")?,
            get("ssm.state_size")?,
            get("ssm.group_count")?,
        )
    })();
    let split_no = values.get("split.no").copied();
    let split_count = values.get("split.count").copied();
    let expert_groups = (|| {
        // Header-only reads for discovery, context estimation and MTP
        // must not scan every tensor descriptor. Only the aggregate path does.
        if !analyze_experts {
            return None;
        }
        if !matches!(architecture.as_str(), "qwen2moe" | "qwen3moe" | "qwen35moe") {
            return None;
        }
        read_expert_descriptors(
            &mut header,
            tensor_count,
            ExpertShape {
                experts: get("expert_count")?,
                embedding: get("embedding_length")?,
                hidden: get("expert_feed_forward_length")?,
                blocks: get("block_count")?,
            },
            alignment?,
            len,
        )
    })();
    Some(GgufMetadata {
        tensor_count,
        split_tensor_count: values.get("split.tensors.count").copied(),
        expert_groups,
        split_no,
        split_count,
        architecture: architecture.clone(),
        hybrid_attention_layers,
        nemochonk_indexer_key_length,
        recurrent_bytes_per_sequence,
        approx_attention_layers,
        approx_recurrent_bytes_per_sequence,
        context_length: get("context_length").and_then(|v| u32::try_from(v).ok()),
        block_count: get("block_count"),
        nextn_predict_layers: get("nextn_predict_layers"),
        expert_count: get("expert_count"),
        expert_feed_forward_length: get("expert_feed_forward_length"),
        expert_used_count: get("expert_used_count")
            .filter(|used| get("expert_count").is_some_and(|total| *used <= total)),
        embedding_length: get("embedding_length"),
        head_count: get("attention.head_count"),
        head_count_kv: get("attention.head_count_kv"),
        key_length: get("attention.key_length"),
        value_length: get("attention.value_length"),
        uniform_attention: [
            "block_count",
            "embedding_length",
            "attention.head_count",
            "attention.head_count_kv",
            "attention.key_length",
            "attention.value_length",
        ]
        .iter()
        .all(|suffix| {
            let key = format!("{architecture}.{suffix}");
            !seen.contains(&key) || values.get(&key).is_some_and(|value| *value > 0)
        }),
    })
}

// Qwen hybrid convolution history and recurrent matrix storage, based on
// llama.cpp n_embd_r/n_embd_s and its F32 recurrent buffers. This estimates
// one sequence's base state, excluding padding and speculative snapshots.
pub(super) fn qwen_recurrent_bytes(
    layers: u64,
    kernel: u64,
    inner: u64,
    state: u64,
    groups: u64,
) -> Option<u64> {
    if [layers, kernel, inner, state, groups].contains(&0) {
        return None;
    }
    let channels = inner.checked_add(groups.checked_mul(state)?.checked_mul(2)?)?;
    let history = kernel.checked_sub(1)?.checked_mul(channels)?;
    let matrix = inner.checked_mul(state)?;
    history
        .checked_add(matrix)?
        .checked_mul(layers)?
        .checked_mul(4)
}

// GGML block storage sizes include the quantization scale(s).
pub(super) fn cache_row_bytes(elements: u64, cache_type: &str) -> Option<u64> {
    let (block, bytes): (u64, u64) = match cache_type.trim().to_ascii_lowercase().as_str() {
        "" | "f16" | "bf16" => (1, 2),
        "f32" => (1, 4),
        "q8_0" => (32, 34),
        "q5_0" => (32, 22),
        "q5_1" => (32, 24),
        "q4_0" | "iq4_nl" => (32, 18),
        "q4_1" => (32, 20),
        _ => return None,
    };
    elements
        .checked_add(block - 1)?
        .checked_div(block)?
        .checked_mul(bytes)
}

impl GgufMetadata {
    /// Logical routed expert matrix elements per standard gated FFN layer.
    /// Not a byte estimate: quantization, padding and shared experts differ.
    #[cfg(test)]
    pub(in super::super) fn routed_expert_elements_per_layer(&self) -> Option<u64> {
        if !matches!(
            self.architecture.as_str(),
            "qwen2moe" | "qwen3moe" | "qwen35moe"
        ) {
            return None;
        }
        let experts = self.expert_count?;
        let used = self.expert_used_count?;
        let embedding = self.embedding_length?;
        let hidden = self.expert_feed_forward_length?;
        if used > experts || [experts, used, embedding, hidden].contains(&0) {
            return None;
        }
        experts
            .checked_mul(embedding)?
            .checked_mul(hidden)?
            .checked_mul(3)
    }

    /// Approximate KV tensor storage only, excluding padding between tensors,
    /// execution buffers, recurrent state, projectors and allocator overhead.
    pub(in super::super) fn kv_bytes_per_token(&self, cache_k: &str, cache_v: &str) -> Option<u64> {
        // Do not apply dense-attention assumptions to hybrid/MLA/recurrent
        // architectures or metadata containing per-layer attention arrays.
        if !self.uniform_attention
            || !matches!(
                self.architecture.as_str(),
                "llama" | "qwen2" | "qwen3" | "qwen2moe" | "qwen3moe"
            )
        {
            return None;
        }
        self.attention_cache_bytes(self.block_count?, cache_k, cache_v)
    }

    /// Partial estimate for hybrid Qwen models: only full-attention KV.
    /// Recurrent state and runtime overhead must not be inferred from this.
    pub(in super::super) fn hybrid_attention_kv_bytes_per_token(
        &self,
        cache_k: &str,
        cache_v: &str,
    ) -> Option<u64> {
        if self.architecture == "nemochonk" {
            // Each attention layer has one K/V head and a separate key-only index.
            let key = cache_row_bytes(self.key_length?, cache_k)?;
            let value = cache_row_bytes(self.value_length?, cache_v)?;
            let index = cache_row_bytes(self.nemochonk_indexer_key_length?, cache_k)?;
            return key
                .checked_add(value)?
                .checked_add(index)?
                .checked_mul(self.hybrid_attention_layers?);
        }
        if !self.uniform_attention {
            return None;
        }
        self.attention_cache_bytes(self.hybrid_attention_layers?, cache_k, cache_v)
    }

    /// Upper-bound cache size for an architecture Loors has no exact layout for: every attention
    /// layer stored at full size. Compressed or windowed attention takes less, so this can only
    /// overstate. For showing a range to the user, never for sizing a load.
    pub(in super::super) fn approx_kv_bytes_per_token(
        &self,
        cache_k: &str,
        cache_v: &str,
    ) -> Option<u64> {
        if !self.uniform_attention {
            return None;
        }
        self.attention_cache_bytes(self.approx_attention_layers?, cache_k, cache_v)
    }

    /// Logical context storage, including known recurrent state for hybrid models.
    /// Unknown layouts (including unverified MTP) remain unknown.
    pub(in super::super) fn context_storage_bytes(
        &self,
        tokens: u64,
        sequences: u64,
        cache_k: &str,
        cache_v: &str,
    ) -> Option<u64> {
        if tokens == 0 || sequences == 0 || self.nextn_predict_layers.is_some() {
            return None;
        }
        if let Some(per_token) = self.kv_bytes_per_token(cache_k, cache_v) {
            return per_token.checked_mul(tokens);
        }
        let attention = self
            .hybrid_attention_kv_bytes_per_token(cache_k, cache_v)?
            .checked_mul(tokens)?;
        let recurrent = self.recurrent_bytes_per_sequence?.checked_mul(sequences)?;
        attention.checked_add(recurrent)
    }

    pub(super) fn attention_cache_bytes(
        &self,
        layers: u64,
        cache_k: &str,
        cache_v: &str,
    ) -> Option<u64> {
        let heads = self.head_count?;
        let kv_heads = self.head_count_kv?;
        if layers == 0 || heads == 0 || kv_heads == 0 || kv_heads > heads || heads % kv_heads != 0 {
            return None;
        }
        let default_dim = self
            .embedding_length
            .filter(|n| *n > 0 && *n % heads == 0)
            .map(|n| n / heads);
        let k = self.key_length.or(default_dim)?;
        let v = self.value_length.or(default_dim)?;
        if k == 0 || v == 0 {
            return None;
        }
        // Round each head independently, rather than underestimate block padding.
        let k_bytes = cache_row_bytes(k, cache_k)?;
        let v_bytes = cache_row_bytes(v, cache_v)?;
        layers
            .checked_mul(kv_heads)?
            .checked_mul(k_bytes.checked_add(v_bytes)?)
    }
}

/// The model's Jinja chat template (`tokenizer.chat_template`), if the file carries one.
/// Only the header is read, never tensor data.
pub(in super::super) fn read_chat_template(path: &Path) -> Option<String> {
    const MAX_TEMPLATE: u64 = 512 * 1024;
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut header = Header {
        reader: BufReader::new(file),
        remaining: len.min(MAX_HEADER),
    };
    if &header.read::<4>()? != b"GGUF" {
        return None;
    }
    if !matches!(header.u32()?, 2 | 3) {
        return None;
    }
    let _tensors = header.u64()?;
    let fields = header.u64()?;
    if fields > MAX_FIELDS {
        return None;
    }
    for _ in 0..fields {
        let key = header.text()?;
        let ty = header.u32()?;
        if key == "tokenizer.chat_template" && ty == 8 {
            return header.text_up_to(MAX_TEMPLATE);
        }
        header.skip_value(ty)?;
    }
    None
}
