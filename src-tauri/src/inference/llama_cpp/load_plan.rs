//! How to load a model on this machine, and what to try next if it does not fit.

use crate::inference::ModelLoadConfig;

#[derive(Clone, Default)]
pub(super) struct RuntimeCapabilities {
    pub(super) device_selection: bool,
    pub(super) log_verbosity: bool,
    pub(super) unified_context: bool,
    pub(super) auto_gpu_layers: bool,
    pub(super) fit: bool,
    pub(super) fit_target: bool,
    pub(super) mtp: bool,
    pub(super) cpu_moe: bool,
    pub(super) n_cpu_moe: bool,
    pub(super) model_alias: bool,
    pub(super) api_key_file: bool,
}

// Keep eligibility independent of process startup so incompatible combinations
// can be tested without a llama-server executable.
#[derive(Default)]
pub(super) struct LoadOutcome {
    pub(super) gpu_oom: bool,
    pub(super) mtp_attempted: bool,
    pub(super) moe_unsupported: bool,
}

pub(super) struct LoadAttempt<'a> {
    pub(super) allow_mtp: bool,
    pub(super) moe: MoeOffload,
    pub(super) recovery_storage: Option<&'a Option<std::collections::HashMap<u64, u64>>>,
    pub(super) preventive: Option<(&'a mut Option<u64>, &'a mut Option<MoeOffload>)>,
}

impl<'a> LoadAttempt<'a> {
    pub(super) fn new(allow_mtp: bool, moe: MoeOffload) -> Self {
        Self {
            allow_mtp,
            moe,
            recovery_storage: None,
            preventive: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MoeOffload {
    None,
    Full,
    Layers(u64),
}

impl MoeOffload {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Full => "full",
            Self::Layers(_) => "dynamic_partial",
        }
    }
}

// Host headroom is a safety gate, not an estimate of expert tensor size.
pub(super) fn budgeted_moe_recovery_modes(
    _shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
) -> Vec<MoeOffload> {
    if available_ram.is_none_or(|mb| mb < 2048) {
        return vec![];
    }
    match budgeted {
        Some(0) => vec![],
        Some(n @ 1..=4096) => {
            let small = (n / 2).max(1);
            if small == n {
                vec![MoeOffload::Layers(n)]
            } else {
                vec![MoeOffload::Layers(small), MoeOffload::Layers(n)]
            }
        }
        Some(_) => vec![],
        // Unknown tensor sizes or host headroom cannot justify an automatic offload.
        None => vec![],
    }
}

// Never replace native fitting when it is supported.
pub(super) fn preventive_expert_mode(
    caps: &RuntimeCapabilities,
    suggested: Option<u64>,
) -> Option<MoeOffload> {
    if caps.fit || !caps.n_cpu_moe {
        return None;
    }
    suggested
        .filter(|n| (1..=4096).contains(n))
        .map(MoeOffload::Layers)
}

#[cfg(test)]
#[test]
pub(super) fn preventive_expert_placement_only_on_legacy_runtime() {
    let legacy = parse_runtime_capabilities("--n-cpu-moe N");
    let native = parse_runtime_capabilities("--n-cpu-moe N\n--fit [on|off]");
    assert!(preventive_expert_mode(&legacy, Some(4)) == Some(MoeOffload::Layers(4)));
    assert!(preventive_expert_mode(&native, Some(4)).is_none());
    assert!(preventive_expert_mode(&RuntimeCapabilities::default(), Some(4)).is_none());
    assert!(preventive_expert_mode(&legacy, None).is_none());
    assert!(preventive_expert_mode(&legacy, Some(0)).is_none());
    assert!(preventive_expert_mode(&legacy, Some(4097)).is_none());
}

// Revalidate the cold-load candidate against fresh host headroom. Keep the
// native fitting attempt first and at most two increasing recovery placements.
pub(super) fn prioritized_moe_recovery_modes(
    shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
    suggested: Option<u64>,
) -> Vec<MoeOffload> {
    if !shared && available_ram.is_some_and(|mb| mb >= 2048) {
        if let (Some(n @ 1..=4096), Some(candidate)) = (budgeted, suggested) {
            if candidate > 0 && candidate <= n {
                return if candidate == n {
                    vec![MoeOffload::Layers(n)]
                } else {
                    vec![MoeOffload::Layers(candidate), MoeOffload::Layers(n)]
                };
            }
        }
    }
    budgeted_moe_recovery_modes(shared, available_ram, budgeted)
}

#[cfg(test)]
#[test]
pub(super) fn prioritized_moe_recovery_requires_fresh_budget() {
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(8), Some(6))
            == vec![MoeOffload::Layers(6), MoeOffload::Layers(8)]
    );
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(8), Some(8))
            == vec![MoeOffload::Layers(8)]
    );
    assert!(
        prioritized_moe_recovery_modes(false, Some(8192), Some(4), Some(6))
            == vec![MoeOffload::Layers(2), MoeOffload::Layers(4)]
    );
    assert!(prioritized_moe_recovery_modes(false, Some(8192), Some(0), Some(6)).is_empty());
    assert!(
        prioritized_moe_recovery_modes(true, Some(8192), Some(8), Some(6))
            == vec![MoeOffload::Layers(4), MoeOffload::Layers(8)]
    );
    assert!(prioritized_moe_recovery_modes(false, Some(8192), None, Some(6)).is_empty());
    assert!(prioritized_moe_recovery_modes(false, None, Some(8), Some(6)).is_empty());
}

#[cfg(test)]
#[test]
pub(super) fn budgeted_moe_recovery_is_bounded_and_preserves_fallback() {
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(0)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(1)) == vec![MoeOffload::Layers(1)]);
    assert!(
        budgeted_moe_recovery_modes(true, Some(8192), Some(7))
            == vec![MoeOffload::Layers(3), MoeOffload::Layers(7)]
    );
    assert!(
        budgeted_moe_recovery_modes(false, Some(8192), Some(4096))
            == vec![MoeOffload::Layers(2048), MoeOffload::Layers(4096)]
    );
    assert!(budgeted_moe_recovery_modes(false, Some(8192), Some(4097)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(8192), None).is_empty());
    assert!(budgeted_moe_recovery_modes(true, None, None).is_empty());
    assert!(budgeted_moe_recovery_modes(true, None, Some(7)).is_empty());
    assert!(budgeted_moe_recovery_modes(false, Some(1024), Some(7)).is_empty());
}

// Full-only runtimes may offload all experts only with complete verified
// coverage and a fresh host budget sufficient for every routed layer.
pub(super) fn compatible_moe_recovery_modes(
    caps: &RuntimeCapabilities,
    shared: bool,
    available_ram: Option<u64>,
    budgeted: Option<u64>,
    total_layers: Option<u64>,
    suggested: Option<u64>,
) -> Vec<MoeOffload> {
    if caps.n_cpu_moe {
        return prioritized_moe_recovery_modes(shared, available_ram, budgeted, suggested);
    }
    if caps.cpu_moe
        && available_ram.is_some_and(|mb| mb >= 2048)
        && total_layers.is_some_and(|n| (1..=4096).contains(&n) && budgeted == Some(n))
    {
        return vec![MoeOffload::Full];
    }
    vec![]
}

#[cfg(test)]
#[test]
pub(super) fn full_only_moe_requires_verified_complete_host_budget() {
    let caps = parse_runtime_capabilities("--cpu-moe");
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), Some(4), Some(4), None)
            == vec![MoeOffload::Full]
    );
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), Some(3), Some(4), None).is_empty()
    );
    assert!(compatible_moe_recovery_modes(&caps, false, None, Some(4), Some(4), None).is_empty());
    assert!(
        compatible_moe_recovery_modes(&caps, false, Some(8192), None, Some(4), None).is_empty()
    );
    assert!(compatible_moe_recovery_modes(
        &RuntimeCapabilities::default(),
        false,
        Some(8192),
        Some(4),
        Some(4),
        None
    )
    .is_empty());
}

pub(super) fn moe_offload_args(
    mode: MoeOffload,
    caps: &RuntimeCapabilities,
    metadata: &super::super::gguf_metadata::GgufMetadata,
) -> Option<Vec<String>> {
    let (total, used) = metadata.expert_count.zip(metadata.expert_used_count)?;
    if used == 0 || used > total {
        return None;
    }
    match mode {
        MoeOffload::Layers(n)
            if caps.n_cpu_moe
                && n > 0
                && metadata.block_count.is_some_and(|b| n <= b && b <= 4096) =>
        {
            Some(vec!["--n-cpu-moe".into(), n.to_string()])
        }
        MoeOffload::Full if caps.cpu_moe => Some(vec!["--cpu-moe".into()]),
        _ => None,
    }
}

pub(super) fn mtp_eligible(
    caps: &RuntimeCapabilities,
    metadata: &super::super::gguf_metadata::GgufMetadata,
    slots: Option<u32>,
    multimodal: bool,
) -> bool {
    caps.mtp
        && !multimodal
        && slots.is_none_or(|n| n == 1)
        && matches!(metadata.architecture.as_str(), "qwen35" | "qwen35moe")
        && metadata.nextn_predict_layers.is_some_and(|n| n > 0)
}

pub(super) fn parse_runtime_capabilities(help: &str) -> RuntimeCapabilities {
    let mut caps = RuntimeCapabilities::default();
    let mut gpu_option = false;
    let mut spec_option = false;
    let (mut mentions_auto, mut mentions_all) = (false, false);
    for line in help.lines() {
        let line = line.trim_start();
        if line.starts_with('-') {
            let has_flag = |flag: &str| {
                line.split_whitespace()
                    .take_while(|word| word.starts_with('-'))
                    .any(|word| word.trim_end_matches(',') == flag)
            };
            caps.device_selection |= has_flag("--device");
            caps.log_verbosity |= has_flag("--log-verbosity");
            caps.unified_context |= has_flag("--kv-unified");
            caps.fit |= has_flag("--fit");
            caps.fit_target |= has_flag("--fit-target");
            caps.cpu_moe |= has_flag("--cpu-moe");
            caps.n_cpu_moe |= has_flag("--n-cpu-moe");
            caps.model_alias |= has_flag("--alias");
            caps.api_key_file |= has_flag("--api-key-file");
            spec_option = has_flag("--spec-type");
            gpu_option = has_flag("--n-gpu-layers") || has_flag("--gpu-layers") || has_flag("-ngl");
            mentions_auto = false;
            mentions_all = false;
        }
        if spec_option {
            // Require the explicit MTP mode, not a generic mention of speculation.
            caps.mtp |= line
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| word == "draft-mtp");
        }
        if gpu_option {
            for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                mentions_auto |= word == "auto";
                mentions_all |= word == "all";
            }
            caps.auto_gpu_layers |= mentions_auto && mentions_all;
        }
    }
    caps
}

// Automatic GPU mode may recover from a failed default-sized compute
// buffer allocation. Never change context, quantization, GPU layers, or a
// non-default batch setting; never persist the reduced microbatch.
// Use a single memory pool; never sum host RAM and shared GPU memory.
// DXGI is a per-process budget, not global free VRAM; use it for an
// advisory signal only. Never drive explicit expert placement from DXGI.
pub(super) fn initial_hardware_budget(h: &crate::hardware::HardwareProfile) -> Option<(u64, bool)> {
    if h.gpus.len() != 1 {
        return None;
    }
    if h.shared_memory_likely {
        let host = h.available_ram_mb?;
        let budget = if h.os == "macos" {
            h.metal_recommended_working_set_mb
                .map_or(host, |limit| host.min(limit))
        } else {
            host
        };
        return Some((budget, false));
    }
    if let Some(free) =
        initial_available_memory_mb(false, 1, h.available_ram_mb, h.largest_free_vram_mb)
    {
        return Some((free, true));
    }
    if h.os == "windows" && h.dxgi_memory_budgets.len() == 1 {
        let dxgi = &h.dxgi_memory_budgets[0];
        let headroom = dxgi.local_budget_mb?.saturating_sub(dxgi.local_usage_mb?);
        return Some((headroom, false));
    }
    None
}

pub(super) fn initial_available_memory_mb(
    shared: bool,
    gpu_count: usize,
    host_mb: Option<u64>,
    gpu_mb: Option<u64>,
) -> Option<u64> {
    if gpu_count != 1 {
        return None;
    }

    if shared {
        host_mb
    } else {
        gpu_mb
    }
}

#[cfg(test)]
#[test]
pub(super) fn initial_memory_pool_does_not_double_count_shared_memory() {
    assert_eq!(
        initial_available_memory_mb(true, 1, Some(32768), Some(16384)),
        Some(32768)
    );
    assert_eq!(
        initial_available_memory_mb(false, 1, Some(32768), Some(8192)),
        Some(8192)
    );
    assert_eq!(
        initial_available_memory_mb(false, 2, Some(32768), Some(8192)),
        None
    );
    assert_eq!(initial_available_memory_mb(true, 1, None, Some(8192)), None);
    assert_eq!(
        initial_available_memory_mb(false, 1, Some(32768), Some(0)),
        Some(0)
    );
}

// Conservative storage-pressure signal, not a resident-memory estimate.
pub(super) fn initial_storage_shortfall(model_bytes: u64, available_mb: u64) -> Option<u64> {
    if model_bytes == 0 {
        return None;
    }
    let available = available_mb.checked_mul(1024 * 1024)?;
    // Reserve at least 1 GiB and 15% for runtime allocations.
    let reserve = (available / 100 * 15).max(1024 * 1024 * 1024);
    Some(model_bytes.saturating_sub(available.saturating_sub(reserve)))
}

pub(super) fn initial_storage_pressure(model_bytes: u64, available_mb: u64) -> Option<bool> {
    initial_storage_shortfall(model_bytes, available_mb).map(|bytes| bytes > 0)
}

// Advisory only: disk tensor bytes do not guarantee an equivalent VRAM saving.
pub(super) fn suggested_expert_prefix(
    layers: &std::collections::HashMap<u64, u64>,
    shortfall: u64,
    host_mb: u64,
) -> Option<u64> {
    if shortfall == 0 {
        return None;
    }
    let fit =
        super::super::gguf_metadata::routed_layers_within_host_budget(layers, host_mb, false)?;
    let mut total = 0u64;
    for layer in 0..fit {
        total = total.checked_add(*layers.get(&layer)?)?;
        if total >= shortfall {
            return Some(layer + 1);
        }
    }
    None
}

#[cfg(test)]
#[test]
pub(super) fn preventive_expert_prefix_requires_enough_host_budget_and_storage() {
    use std::collections::HashMap;
    let gib = 1024u64 * 1024 * 1024;
    let layers = HashMap::from([(0, gib), (1, gib), (2, gib), (3, gib)]);
    assert_eq!(suggested_expert_prefix(&layers, gib, 8192), Some(1));
    assert_eq!(suggested_expert_prefix(&layers, gib + 1, 8192), Some(2));
    assert_eq!(suggested_expert_prefix(&layers, 4 * gib, 8192), None);
    assert_eq!(suggested_expert_prefix(&layers, gib, 2048), None);
    assert_eq!(suggested_expert_prefix(&layers, 0, 8192), None);
    assert_eq!(
        suggested_expert_prefix(&HashMap::from([(1, gib)]), gib, 8192),
        None
    );
}

#[cfg(test)]
#[test]
pub(super) fn initial_storage_pressure_reserves_runtime_headroom() {
    let gib = 1024u64 * 1024 * 1024;
    assert_eq!(initial_storage_pressure(6 * gib, 8192), Some(false));
    assert_eq!(initial_storage_pressure(7 * gib, 8192), Some(true));
    assert_eq!(initial_storage_pressure(gib, 0), Some(true));
    assert_eq!(initial_storage_pressure(0, 8192), None);
    assert_eq!(initial_storage_pressure(gib, u64::MAX), None);
}

pub(super) fn memory_retry_config(
    config: &ModelLoadConfig,
    explicit_gpu_oom: bool,
) -> Option<ModelLoadConfig> {
    if !explicit_gpu_oom
        || config.gpu_layers != super::super::GPU_LAYERS_AUTO
        || config.batch_size != 2048
        || config.ubatch_size != 512
    {
        return None;
    }
    let mut retry = config.clone();
    retry.ubatch_size = 128;
    Some(retry)
}

// Explicit expert placement must not be silently changed by automatic fitting.
pub(super) fn gpu_args_for_placement(
    layers: i32,
    caps: &RuntimeCapabilities,
    mode: MoeOffload,
) -> Result<Vec<String>, String> {
    if layers == super::super::GPU_LAYERS_AUTO && mode != MoeOffload::None {
        return gpu_layer_args(-1, caps);
    }
    gpu_layer_args(layers, caps)
}

/// Memory to leave free when the GPU shares its pool with the system (an APU). The desktop and
/// the webview draw from that same pool, and llama.cpp's own margin of 1 GiB leaves them too
/// little: the pool fills up and the compositor or the webview aborts. Only Linux needs this,
/// where the GPU allocation limit is a fixed share of RAM.
pub(super) fn shared_gpu_fit_margin_mb(h: &crate::hardware::HardwareProfile) -> Option<u64> {
    if !h.shared_memory_likely || h.os != "linux" || h.gpus.len() != 1 {
        return None;
    }
    Some((h.total_ram_mb / 16).max(3072))
}

/// The margin the profile asks for wins over the automatic one; 0 leaves the automatic choice.
pub(super) fn profile_fit_margin_mb(automatic: Option<u64>, requested_mb: u32) -> Option<u64> {
    if requested_mb > 0 {
        Some(u64::from(requested_mb))
    } else {
        automatic
    }
}

/// Adds the margin to automatic GPU fitting; explicit GPU settings are left as the user chose.
pub(super) fn with_fit_margin(
    mut gpu_args: Vec<String>,
    caps: &RuntimeCapabilities,
    margin_mb: Option<u64>,
) -> Vec<String> {
    let fitting = gpu_args
        .windows(2)
        .any(|pair| pair[0] == "--fit" && pair[1] == "on");
    if let (true, true, Some(margin)) = (fitting, caps.fit_target, margin_mb) {
        gpu_args.extend(["--fit-target".to_owned(), margin.to_string()]);
    }
    gpu_args
}

pub(super) fn gpu_layer_args(
    layers: i32,
    caps: &RuntimeCapabilities,
) -> Result<Vec<String>, String> {
    let value = match layers {
        super::super::GPU_LAYERS_AUTO if caps.auto_gpu_layers && caps.fit => "auto".to_owned(),
        super::super::GPU_LAYERS_AUTO => "-1".to_owned(),
        -1 if caps.auto_gpu_layers => "all".to_owned(),
        -1 => "-1".to_owned(),
        n if n >= 0 => n.to_string(),
        _ => return Err("Invalid GPU layer setting".into()),
    };
    let mut args = vec!["--n-gpu-layers".to_owned(), value];
    if layers == 0 && caps.device_selection {
        args.extend(["--device".to_owned(), "none".to_owned()]);
    }
    if caps.fit {
        // Upstream defaults to fitting unset parameters. In explicit GPU
        // modes, do not allow that mechanism to change the requested setup.
        let fit = if layers == super::super::GPU_LAYERS_AUTO {
            "on"
        } else {
            "off"
        };
        args.extend(["--fit".to_owned(), fit.to_owned()]);
    }
    Ok(args)
}

#[cfg(test)]
#[test]
fn cpu_only_disables_accelerator_devices_when_supported() {
    let caps = parse_runtime_capabilities("-dev, --device <dev1,dev2,..>\n-fit, --fit [on|off]");
    assert_eq!(
        gpu_layer_args(0, &caps).unwrap(),
        ["--n-gpu-layers", "0", "--device", "none", "--fit", "off"]
    );
    assert!(!gpu_layer_args(1, &caps)
        .unwrap()
        .iter()
        .any(|arg| arg == "--device"));
    assert_eq!(
        gpu_layer_args(0, &RuntimeCapabilities::default()).unwrap(),
        ["--n-gpu-layers", "0"]
    );
}
