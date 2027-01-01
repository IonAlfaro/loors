//! The low-level reader of a GGUF header, with a limit on everything it reads.

use super::parse::{read_metadata_inner, same_expert_layout};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

pub(super) const MAX_HEADER: u64 = 64 * 1024 * 1024;
pub(super) const MAX_FIELDS: u64 = 65_536;
pub(super) const MAX_ARRAY_ITEMS: u64 = 1_000_000;
pub(super) const MAX_TEXT: u64 = 4096;

#[derive(Debug, Default)]
pub(in super::super) struct GgufMetadata {
    pub architecture: String,
    pub context_length: Option<u32>,
    pub block_count: Option<u64>,
    // Positive architecture-scoped prediction layer count; not proof of runtime support.
    pub nextn_predict_layers: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub expert_feed_forward_length: Option<u64>,
    pub(in super::super) expert_groups: Option<HashMap<u64, (u8, u64)>>,
    pub(in super::super) tensor_count: u64,
    pub(in super::super) split_tensor_count: Option<u64>,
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
    pub(in super::super) nemochonk_indexer_key_length: Option<u64>,
    pub recurrent_bytes_per_sequence: Option<u64>,
    /// Attention layers of an architecture Loors does not know, read from the file's own layout keys.
    /// Only for an upper-bound display estimate; never used to size or plan a load.
    pub approx_attention_layers: Option<u64>,
    pub approx_recurrent_bytes_per_sequence: Option<u64>,
}

pub(super) struct Header {
    pub(super) reader: BufReader<File>,
    pub(super) remaining: u64,
}

impl Header {
    pub(super) fn read<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.remaining = self.remaining.checked_sub(N as u64)?;
        let mut bytes = [0u8; N];
        self.reader.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
    pub(super) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.read()?))
    }
    pub(super) fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.read()?))
    }
    pub(super) fn skip(&mut self, len: u64) -> Option<()> {
        self.remaining = self.remaining.checked_sub(len)?;
        self.reader
            .seek(SeekFrom::Current(i64::try_from(len).ok()?))
            .ok()?;
        Some(())
    }
    pub(super) fn text(&mut self) -> Option<String> {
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
    pub(super) fn text_up_to(&mut self, max: u64) -> Option<String> {
        let len = self.u64()?;
        if len > max {
            return None;
        }
        self.remaining = self.remaining.checked_sub(len)?;
        let mut bytes = vec![0u8; len as usize];
        self.reader.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    }
    pub(super) fn skip_string(&mut self) -> Option<()> {
        let len = self.u64()?;
        self.skip(len)
    }
    pub(super) fn unsigned(&mut self, ty: u32) -> Option<u64> {
        match ty {
            0 => Some(u8::from_le_bytes(self.read()?) as u64),
            2 => Some(u16::from_le_bytes(self.read()?) as u64),
            4 => Some(self.u32()? as u64),
            10 => self.u64(),
            _ => None,
        }
    }
    pub(super) fn skip_value(&mut self, ty: u32) -> Option<()> {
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
pub(super) fn tensor_storage_bytes(ty: u32, dims: &[u64]) -> Option<u64> {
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
pub(super) fn tensor_storage_checks_quantization_and_dimensions() {
    assert_eq!(tensor_storage_bytes(12, &[256, 512, 8]), Some(589824));
    assert_eq!(tensor_storage_bytes(1, &[32, 8]), Some(512));
    assert_eq!(tensor_storage_bytes(12, &[255, 8]), None);
    assert_eq!(tensor_storage_bytes(999, &[256]), None);
    assert_eq!(tensor_storage_bytes(0, &[u64::MAX, 2]), None);
    assert_eq!(tensor_storage_bytes(0, &[32, 0]), None);
}

/// The dimensions the expert tensors of a model must have.
pub(super) struct ExpertShape {
    pub(super) experts: u64,
    pub(super) embedding: u64,
    pub(super) hidden: u64,
    pub(super) blocks: u64,
}

/// Optional descriptor scan: which expert tensors each layer has (a bit for each) and their size.
/// Unknown expert formats invalidate the estimate, but do not prevent ordinary metadata discovery.
pub(super) fn read_expert_descriptors(
    header: &mut Header,
    count: u64,
    shape: ExpertShape,
    alignment: u64,
    file_len: u64,
) -> Option<HashMap<u64, (u8, u64)>> {
    let ExpertShape {
        experts,
        embedding,
        hidden,
        blocks,
    } = shape;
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

pub(super) fn complete_expert_groups(
    groups: &HashMap<u64, (u8, u64)>,
) -> Option<HashMap<u64, u64>> {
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
pub(super) fn complete_routed_layer_coverage(
    metadata: &GgufMetadata,
    layers: &HashMap<u64, u64>,
) -> bool {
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
pub(super) fn routed_layer_coverage_rejects_gaps_and_unknown_layouts() {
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

pub(in super::super) fn aggregate_expert_storage(path: &Path) -> Option<HashMap<u64, u64>> {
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
pub(in super::super) fn routed_prefix_storage_bytes(
    layers: &HashMap<u64, u64>,
    count: u64,
) -> Option<u64> {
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
pub(super) fn routed_prefix_storage_checks_coverage_and_overflow() {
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
pub(in super::super) fn routed_layers_within_host_budget(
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
pub(super) fn routed_host_budget_reserves_memory_and_checks_all_layers() {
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

pub(super) fn scalar_width(ty: u32) -> Option<u64> {
    match ty {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// Resolve a bounded, ordered shard set using the same naming rules as model loading.
pub(in super::super) fn expert_shard_paths(path: &Path) -> Option<Vec<std::path::PathBuf>> {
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
pub(in super::super) fn model_file_storage_bytes(path: &Path) -> Option<u64> {
    crate::models::gguf_weight_bytes(path)
}
