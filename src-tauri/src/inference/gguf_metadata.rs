//! Bounded reader of little-endian GGUF v2/v3 metadata. Tensor data is never read.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_HEADER: u64 = 64 * 1024 * 1024;
const MAX_FIELDS: u64 = 65_536;
const MAX_ARRAY_ITEMS: u64 = 1_000_000;
const MAX_TEXT: u64 = 4096;

#[derive(Debug, Default)]
pub(super) struct GgufMetadata {
    pub architecture: String,
    pub context_length: Option<u32>,
    pub block_count: Option<u64>,
    // Positive architecture-scoped prediction layer count; not proof of runtime support.
    pub nextn_predict_layers: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub expert_feed_forward_length: Option<u64>,
    pub(super) expert_groups: Option<HashMap<u64, (u8, u64)>>,
    pub(super) tensor_count: u64,
    pub(super) split_tensor_count: Option<u64>,
    pub split_no: Option<u64>,
    pub split_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    pub uniform_attention: bool,
    // Number of full-attention layers in a known hybrid layout, if verified.
    pub hybrid_attention_layers: Option<u64>,
    pub recurrent_bytes_per_sequence: Option<u64>,
}

struct Header {
    reader: BufReader<File>,
    remaining: u64,
}

impl Header {
    fn read<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.remaining = self.remaining.checked_sub(N as u64)?;
        let mut bytes = [0u8; N];
        self.reader.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.read()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.read()?))
    }
    fn skip(&mut self, len: u64) -> Option<()> {
        self.remaining = self.remaining.checked_sub(len)?;
        self.reader
            .seek(SeekFrom::Current(i64::try_from(len).ok()?))
            .ok()?;
        Some(())
    }
    fn text(&mut self) -> Option<String> {
        let len = self.u64()?;
        if len > MAX_TEXT {
            return None;
        }
        self.remaining = self.remaining.checked_sub(len)?;
        let mut bytes = vec![0u8; len as usize];
        self.reader.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    }
    /// Like `text`, with a caller-chosen cap (chat templates are longer than ordinary values).
    fn text_up_to(&mut self, max: u64) -> Option<String> {
        let len = self.u64()?;
        if len > max {
            return None;
        }
        self.remaining = self.remaining.checked_sub(len)?;
        let mut bytes = vec![0u8; len as usize];
        self.reader.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    }
    fn skip_string(&mut self) -> Option<()> {
        let len = self.u64()?;
        self.skip(len)
    }
    fn unsigned(&mut self, ty: u32) -> Option<u64> {
        match ty {
            0 => Some(u8::from_le_bytes(self.read()?) as u64),
            2 => Some(u16::from_le_bytes(self.read()?) as u64),
            4 => Some(self.u32()? as u64),
            10 => self.u64(),
            _ => None,
        }
    }
    fn skip_value(&mut self, ty: u32) -> Option<()> {
        if let Some(width) = scalar_width(ty) {
            return self.skip(width);
        }
        match ty {
            8 => self.skip_string(),
            9 => {
                let element = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY_ITEMS {
                    return None;
                }
                if let Some(width) = scalar_width(element) {
                    return self.skip(width.checked_mul(count)?);
                }
                // GGUF arrays cannot contain nested arrays.
                if element != 8 {
                    return None;
                }
                for _ in 0..count {
                    self.skip_string()?;
                }
                Some(())
            }
            _ => None,
        }
    }
}

// GGML storage layout for common float and quantized tensor types.
fn tensor_storage_bytes(ty: u32, dims: &[u64]) -> Option<u64> {
    let (block, bytes): (u64, u64) = match ty {
        0 => (1, 4),
        1 | 30 => (1, 2),
        2 => (32, 18),
        3 => (32, 20),
        6 => (32, 22),
        7 => (32, 24),
        8 => (32, 34),
        10 => (256, 84),
        11 => (256, 110),
        12 => (256, 144),
        13 => (256, 176),
        14 => (256, 210),
        _ => return None,
    };
    let (&row, rest) = dims.split_first()?;
    if row == 0 || row % block != 0 || rest.contains(&0) {
        return None;
    }
    rest.iter()
        .try_fold(row.checked_div(block)?.checked_mul(bytes)?, |size, dim| {
            size.checked_mul(*dim)
        })
}

#[cfg(test)]
#[test]
fn tensor_storage_checks_quantization_and_dimensions() {
    assert_eq!(tensor_storage_bytes(12, &[256, 512, 8]), Some(589824));
    assert_eq!(tensor_storage_bytes(1, &[32, 8]), Some(512));
    assert_eq!(tensor_storage_bytes(12, &[255, 8]), None);
    assert_eq!(tensor_storage_bytes(999, &[256]), None);
    assert_eq!(tensor_storage_bytes(0, &[u64::MAX, 2]), None);
    assert_eq!(tensor_storage_bytes(0, &[32, 0]), None);
}

// Optional descriptor scan. Unknown expert formats invalidate the estimate,
// but do not prevent ordinary metadata discovery.
#[allow(clippy::too_many_arguments)]
fn read_expert_descriptors(
    header: &mut Header,
    count: u64,
    experts: u64,
    embedding: u64,
    hidden: u64,
    blocks: u64,
    alignment: u64,
    file_len: u64,
) -> Option<HashMap<u64, (u8, u64)>> {
    if count == 0 || count > 262_144 {
        return None;
    }
    let mut layers = HashMap::<u64, u64>::new();
    let mut names = std::collections::HashSet::new();
    let mut masks = HashMap::<u64, u8>::new();
    let mut ranges = Vec::new();
    if !alignment.is_power_of_two() || alignment > 65536 {
        return None;
    }
    for _ in 0..count {
        let name = header.text()?;
        let n = header.u32()?;
        if !(1..=4).contains(&n) {
            return None;
        }
        let mut dims = [0u64; 4];
        for dim in &mut dims[..n as usize] {
            *dim = header.u64()?;
        }
        let ty = header.u32()?;
        let offset = header.u64()?;
        let Some(rest) = name.strip_prefix("blk.") else {
            continue;
        };
        let Some((layer, suffix)) = rest.split_once('.') else {
            continue;
        };
        let bit = match suffix {
            "ffn_gate_exps.weight" => 1,
            "ffn_up_exps.weight" => 2,
            "ffn_down_exps.weight" => 4,
            "ffn_gate_up_exps.weight" => 8,
            _ => continue,
        };
        let layer = layer.parse::<u64>().ok()?;
        if layer >= blocks || layer >= 4096 || !names.insert(name) {
            return None;
        }
        let mask = masks.entry(layer).or_default();
        if *mask & bit != 0 || n != 3 {
            return None;
        }
        let expected = match bit {
            1 | 2 => [embedding, hidden, experts],
            4 => [hidden, embedding, experts],
            8 => [embedding, hidden.checked_mul(2)?, experts],
            _ => return None,
        };
        if dims[..3] != expected {
            return None;
        }
        *mask |= bit;
        let bytes = tensor_storage_bytes(ty, &dims[..n as usize])?;
        if offset % alignment != 0 {
            return None;
        }
        ranges.push((offset, offset.checked_add(bytes)?));
        let total = layers.entry(layer).or_default();
        *total = total.checked_add(bytes)?;
    }
    let position = header.reader.stream_position().ok()?;
    let data_start = position.checked_add(alignment - 1)? & !(alignment - 1);
    ranges.sort_unstable();
    let mut previous_end = 0;
    for (start, end) in ranges {
        if start < previous_end || data_start.checked_add(end)? > file_len {
            return None;
        }
        previous_end = end;
    }
    // A layer must contain gate/up/down or fused gate-up plus down.
    Some(
        layers
            .into_iter()
            .map(|(layer, bytes)| (layer, (masks[&layer], bytes)))
            .collect(),
    )
}

fn complete_expert_groups(groups: &HashMap<u64, (u8, u64)>) -> Option<HashMap<u64, u64>> {
    if groups.is_empty() || groups.values().any(|(mask, _)| !matches!(*mask, 7 | 12)) {
        return None;
    }
    Some(
        groups
            .iter()
            .map(|(&layer, &(_, bytes))| (layer, bytes))
            .collect(),
    )
}

// Only accept full coverage for architectures with a known all-routed layout.
// Qwen2 MoE can interleave dense layers; leave that layout unestimated here.
fn complete_routed_layer_coverage(metadata: &GgufMetadata, layers: &HashMap<u64, u64>) -> bool {
    if !matches!(metadata.architecture.as_str(), "qwen3moe" | "qwen35moe") {
        return false;
    }
    let Some(blocks) = metadata.block_count else {
        return false;
    };
    // MTP is eligible only when every declared block (including prediction
    // blocks) has a complete, shape-checked routed tensor group. Never infer
    // storage for a missing prediction layer or an unknown layout.
    if let Some(prediction) = metadata.nextn_predict_layers {
        if metadata.architecture != "qwen35moe" || prediction == 0 || prediction >= blocks {
            return false;
        }
    }
    blocks > 0
        && blocks <= 4096
        && layers.len() as u64 == blocks
        && (0..blocks).all(|layer| layers.get(&layer).is_some_and(|bytes| *bytes > 0))
}

#[cfg(test)]
#[test]
fn routed_layer_coverage_rejects_gaps_and_unknown_layouts() {
    let mut metadata = GgufMetadata {
        architecture: "qwen3moe".into(),
        block_count: Some(2),
        ..Default::default()
    };
    let mut layers = HashMap::from([(0, 100), (1, 200)]);
    assert!(complete_routed_layer_coverage(&metadata, &layers));
    layers.remove(&1);
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
    layers.insert(2, 200);
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
    layers.remove(&2);
    layers.insert(1, 200);
    metadata.nextn_predict_layers = Some(1);
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
    metadata.architecture = "qwen35moe".into();
    assert!(complete_routed_layer_coverage(&metadata, &layers));
    layers.remove(&1);
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
    layers.insert(1, 200);
    metadata.nextn_predict_layers = Some(2);
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
    metadata.nextn_predict_layers = None;
    metadata.architecture = "qwen2moe".into();
    assert!(!complete_routed_layer_coverage(&metadata, &layers));
}

pub(super) fn aggregate_expert_storage(path: &Path) -> Option<HashMap<u64, u64>> {
    let paths = expert_shard_paths(path)?;
    let count = paths.len() as u64;
    let mut first: Option<GgufMetadata> = None;
    let mut combined = HashMap::<u64, (u8, u64)>::new();
    let mut actual_tensors = 0u64;
    let mut declared_tensors = None;
    for (index, shard) in paths.iter().enumerate() {
        let mut metadata = read_metadata_inner(shard, true, first.as_ref())?;
        actual_tensors = actual_tensors.checked_add(metadata.tensor_count)?;
        if let Some(total) = metadata.split_tensor_count {
            if declared_tensors.is_some_and(|previous| previous != total) {
                return None;
            }
            declared_tensors = Some(total);
        }
        let identity = (metadata.split_no, metadata.split_count);
        if identity != (Some(index as u64), Some(count))
            && !(count == 1 && identity == (None, None))
        {
            return None;
        }
        if first
            .as_ref()
            .is_some_and(|base| !same_expert_layout(base, &metadata))
        {
            return None;
        }
        for (layer, (mask, bytes)) in metadata.expert_groups.take()? {
            let entry = combined.entry(layer).or_default();
            if entry.0 & mask != 0 {
                return None;
            }
            entry.0 |= mask;
            entry.1 = entry.1.checked_add(bytes)?;
        }
        if first.is_none() {
            first = Some(metadata);
        }
    }
    if declared_tensors.is_some_and(|total| total != actual_tensors) {
        return None;
    }
    let base = first?;
    let layers = complete_expert_groups(&combined)?;
    if !complete_routed_layer_coverage(&base, &layers) {
        return None;
    }
    Some(layers)
}

/// Storage of routed expert weights in the first N layers, excluding runtime overhead.
pub(super) fn routed_prefix_storage_bytes(layers: &HashMap<u64, u64>, count: u64) -> Option<u64> {
    if count == 0 || count > 4096 || count > layers.len() as u64 {
        return None;
    }
    (0..count).try_fold(0u64, |total, layer| {
        let bytes = *layers.get(&layer)?;
        if bytes == 0 {
            return None;
        }
        total.checked_add(bytes)
    })
}

#[cfg(test)]
#[test]
fn routed_prefix_storage_checks_coverage_and_overflow() {
    let layers = HashMap::from([(0, 100u64), (1, 200), (2, 400)]);
    assert_eq!(routed_prefix_storage_bytes(&layers, 1), Some(100));
    assert_eq!(routed_prefix_storage_bytes(&layers, 2), Some(300));
    assert_eq!(routed_prefix_storage_bytes(&layers, 3), Some(700));
    assert_eq!(routed_prefix_storage_bytes(&layers, 0), None);
    assert_eq!(routed_prefix_storage_bytes(&layers, 4), None);
    assert_eq!(
        routed_prefix_storage_bytes(&HashMap::from([(0, 100), (2, 200)]), 2),
        None
    );
    assert_eq!(
        routed_prefix_storage_bytes(&HashMap::from([(0, u64::MAX), (1, 1)]), 2),
        None
    );
    assert_eq!(
        routed_prefix_storage_bytes(&HashMap::from([(0, 0)]), 1),
        None
    );
}

/// Conservative host budget for additional routed weights, not a runtime allocation guarantee.
pub(super) fn routed_layers_within_host_budget(
    layers: &HashMap<u64, u64>,
    available_ram_mb: u64,
    shared_memory: bool,
) -> Option<u64> {
    let available = available_ram_mb.checked_mul(1024 * 1024)?;
    let reserve = (available / 4).max(2 * 1024 * 1024 * 1024);
    let remaining = available.saturating_sub(reserve);
    // Shared memory cannot be treated as an independent GPU memory pool.
    let budget = if shared_memory {
        remaining / 4
    } else {
        remaining / 2
    };
    let count = u64::try_from(layers.len()).ok()?;
    if count == 0 || count > 4096 {
        return None;
    }
    let mut total = 0u64;
    let mut fit = 0;
    for layer in 0..count {
        let bytes = *layers.get(&layer)?;
        if bytes == 0 {
            return None;
        }
        total = total.checked_add(bytes)?;
        if total <= budget {
            fit = layer + 1;
        }
    }
    Some(fit)
}

#[cfg(test)]
#[test]
fn routed_host_budget_reserves_memory_and_checks_all_layers() {
    let gib = 1024u64 * 1024 * 1024;
    let layers = HashMap::from([(0, gib), (1, gib), (2, gib), (3, gib)]);
    assert_eq!(
        routed_layers_within_host_budget(&layers, 8192, false),
        Some(3)
    );
    assert_eq!(
        routed_layers_within_host_budget(&layers, 8192, true),
        Some(1)
    );
    assert_eq!(
        routed_layers_within_host_budget(&layers, 2048, false),
        Some(0)
    );
    assert_eq!(
        routed_layers_within_host_budget(&layers, u64::MAX, false),
        None
    );
    assert_eq!(
        routed_layers_within_host_budget(&HashMap::from([(0, gib), (2, gib)]), 8192, false),
        None
    );
}

fn scalar_width(ty: u32) -> Option<u64> {
    match ty {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// Resolve a bounded, ordered shard set using the same naming rules as model loading.
pub(super) fn expert_shard_paths(path: &Path) -> Option<Vec<std::path::PathBuf>> {
    let name = path.file_name()?.to_str()?;
    let Some((prefix, index, count)) = crate::models::split_gguf_name(name) else {
        return Some(vec![path.to_path_buf()]);
    };
    if count == 0 || count > 256 || index == 0 || index > count {
        return None;
    }
    let ext = path.extension()?.to_str()?;
    let mut paths = Vec::new();
    for i in 1..=count {
        let shard = path.with_file_name(format!("{prefix}-{i:05}-of-{count:05}.{ext}"));
        let metadata = std::fs::symlink_metadata(&shard).ok()?;
        if !metadata.is_file() || metadata.len() == 0 {
            return None;
        }
        paths.push(shard);
    }
    Some(paths)
}

/// On-disk size, not an estimate of resident GPU or host memory.
pub(super) fn model_file_storage_bytes(path: &Path) -> Option<u64> {
    crate::models::gguf_weight_bytes(path)
}

#[cfg(test)]
#[test]
fn model_storage_counts_all_shards_and_rejects_missing_files() {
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
fn same_expert_layout(first: &GgufMetadata, metadata: &GgufMetadata) -> bool {
    metadata.architecture == first.architecture
        && metadata.nextn_predict_layers == first.nextn_predict_layers
        && metadata.block_count == first.block_count
        && metadata.embedding_length == first.embedding_length
        && metadata.expert_count == first.expert_count
        && metadata.expert_used_count == first.expert_used_count
        && metadata.expert_feed_forward_length == first.expert_feed_forward_length
}

pub(super) fn read_metadata(path: &Path) -> Option<GgufMetadata> {
    read_metadata_inner(path, false, None)
}

/// The header fields the loader keeps, with the bookkeeping needed to validate them.
struct ParsedFields {
    architecture: Option<String>,
    alignment: Option<u64>,
    values: HashMap<String, u64>,
    seen: std::collections::HashSet<String>,
    recurrent_layouts: HashMap<String, (u64, u64)>,
}

/// Walks the key/value section, keeping the fields that size memory use and skipping the rest.
/// Any duplicate or malformed field of interest rejects the whole file.
fn read_header_fields(header: &mut Header, fields: u64) -> Option<ParsedFields> {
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

fn read_metadata_inner(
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
    let hybrid_attention_layers = (|| {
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
            get("expert_count")?,
            get("embedding_length")?,
            get("expert_feed_forward_length")?,
            get("block_count")?,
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
        recurrent_bytes_per_sequence,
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
fn qwen_recurrent_bytes(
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
fn cache_row_bytes(elements: u64, cache_type: &str) -> Option<u64> {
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
    pub(super) fn routed_expert_elements_per_layer(&self) -> Option<u64> {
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
    pub(super) fn kv_bytes_per_token(&self, cache_k: &str, cache_v: &str) -> Option<u64> {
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
    pub(super) fn hybrid_attention_kv_bytes_per_token(
        &self,
        cache_k: &str,
        cache_v: &str,
    ) -> Option<u64> {
        if !self.uniform_attention {
            return None;
        }
        self.attention_cache_bytes(self.hybrid_attention_layers?, cache_k, cache_v)
    }

    /// Logical context storage, including known recurrent state for hybrid models.
    /// Unknown layouts (including unverified MTP) remain unknown.
    pub(super) fn context_storage_bytes(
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

    fn attention_cache_bytes(&self, layers: u64, cache_k: &str, cache_v: &str) -> Option<u64> {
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
pub(super) fn read_chat_template(path: &Path) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
