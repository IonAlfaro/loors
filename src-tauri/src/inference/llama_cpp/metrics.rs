//! Memory and speed of the loaded model.

use serde::Serialize;
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RuntimeBuffers {
    pub(super) weights_bytes: u64,
    pub(super) context_bytes: u64,
    pub(super) compute_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMemorySample {
    pub model_path: String,
    pub pid: u32,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub macos_physical_footprint_bytes: Option<u64>,
    pub amd_gpu_memory: Option<crate::hardware::AmdProcessMemory>,
    pub nvidia_gpu_memory: Vec<crate::hardware::NvidiaProcessMemory>,
    pub windows_gpu_memory: Vec<crate::hardware::WindowsGpuProcessMemory>,
    pub context_size: u32,
    pub(super) buffers: RuntimeBuffers,
    pub effective_ubatch_size: u32,
    pub memory_retry_used: bool,
    pub mtp_enabled: bool,
    pub moe_offload_mode: &'static str,
    pub moe_requested_cpu_layers: Option<u64>,
    pub moe_requested_expert_weight_bytes: Option<u64>,
    pub last_speculative: Option<SpeculativeSample>,
    pub speculative_totals: SpeculativeTotals,
    pub mtp_observations: MtpObservations,
    pub generation_totals: GenerationTotals,
    pub prefill_totals: GenerationTotals,
    pub peaks: RuntimeMemoryPeaks,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMemoryPeaks {
    pub sample_count: u64,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub macos_physical_footprint_bytes: Option<u64>,
    pub amd_vram_bytes: Option<u64>,
    pub amd_gtt_bytes: Option<u64>,
    pub nvidia_bytes_by_uuid: BTreeMap<String, u64>,
    pub windows_gpu_by_adapter: BTreeMap<String, crate::hardware::WindowsGpuProcessMemory>,
}

impl RuntimeMemoryPeaks {
    pub(super) fn observe(
        &mut self,
        resident: u64,
        virtual_bytes: u64,
        macos_footprint: Option<u64>,
        amd: Option<&crate::hardware::AmdProcessMemory>,
        nvidia: &[crate::hardware::NvidiaProcessMemory],
        windows: &[crate::hardware::WindowsGpuProcessMemory],
    ) {
        self.sample_count = self.sample_count.saturating_add(1);
        self.resident_bytes = self.resident_bytes.max(resident);
        self.virtual_bytes = self.virtual_bytes.max(virtual_bytes);
        self.macos_physical_footprint_bytes =
            self.macos_physical_footprint_bytes.max(macos_footprint);
        if let Some(amd) = amd {
            self.amd_vram_bytes = self.amd_vram_bytes.max(amd.vram_bytes);
            self.amd_gtt_bytes = self.amd_gtt_bytes.max(amd.gtt_bytes);
        }
        for gpu in windows {
            if let Some(peak) = self.windows_gpu_by_adapter.get_mut(&gpu.adapter_id) {
                peak.dedicated_bytes = peak.dedicated_bytes.max(gpu.dedicated_bytes);
                peak.shared_bytes = peak.shared_bytes.max(gpu.shared_bytes);
            } else if self.windows_gpu_by_adapter.len() < 64 {
                self.windows_gpu_by_adapter
                    .insert(gpu.adapter_id.clone(), gpu.clone());
            }
        }
        for gpu in nvidia {
            let Some(bytes) = gpu.used_bytes else {
                continue;
            };
            if let Some(peak) = self.nvidia_bytes_by_uuid.get_mut(&gpu.gpu_uuid) {
                *peak = (*peak).max(bytes);
            } else if self.nvidia_bytes_by_uuid.len() < 64 {
                self.nvidia_bytes_by_uuid
                    .insert(gpu.gpu_uuid.clone(), bytes);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeculativeSample {
    pub drafted: u64,
    pub accepted: u64,
}

pub(super) fn speculative_sample(t: &Value) -> Option<SpeculativeSample> {
    let drafted = t.get("draft_n")?.as_u64()?;
    let accepted = t.get("draft_n_accepted")?.as_u64()?;
    (accepted <= drafted).then_some(SpeculativeSample { drafted, accepted })
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeculativeTotals {
    pub measured_generations: u64,
    pub drafted: u64,
    pub accepted: u64,
}

impl SpeculativeTotals {
    pub(super) fn observe(&mut self, sample: &SpeculativeSample) {
        let Some(drafted) = self.drafted.checked_add(sample.drafted) else {
            return;
        };
        let Some(accepted) = self.accepted.checked_add(sample.accepted) else {
            return;
        };
        let Some(measured_generations) = self.measured_generations.checked_add(1) else {
            return;
        };
        self.drafted = drafted;
        self.accepted = accepted;
        self.measured_generations = measured_generations;
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationTotals {
    pub measured_generations: u64,
    pub tokens: u64,
    pub milliseconds: f64,
}

impl GenerationTotals {
    pub(super) fn observe(&mut self, tokens: u64, milliseconds: f64) {
        if tokens == 0 || !milliseconds.is_finite() || milliseconds <= 0.0 {
            return;
        }
        let Some(total_tokens) = self.tokens.checked_add(tokens) else {
            return;
        };
        let Some(count) = self.measured_generations.checked_add(1) else {
            return;
        };
        let total_ms = self.milliseconds + milliseconds;
        if !total_ms.is_finite() {
            return;
        }
        self.tokens = total_tokens;
        self.milliseconds = total_ms;
        self.measured_generations = count;
    }
}

/// Paired, completed MTP observations from the same runtime timing event.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MtpObservations {
    pub generation: GenerationTotals,
    pub speculation: SpeculativeTotals,
}

impl MtpObservations {
    pub(super) fn observe(&mut self, tokens: u64, milliseconds: f64, sample: &SpeculativeSample) {
        if sample.drafted == 0 || sample.accepted > sample.drafted || sample.accepted > tokens {
            return;
        }
        let mut generation = self.generation.clone();
        let mut speculation = self.speculation.clone();
        generation.observe(tokens, milliseconds);
        speculation.observe(sample);
        if generation.measured_generations == self.generation.measured_generations
            || speculation.measured_generations == self.speculation.measured_generations
        {
            return;
        }
        self.generation = generation;
        self.speculation = speculation;
    }
}

pub(super) fn mtp_timing_sample(t: &Value) -> Option<(u64, f64, SpeculativeSample)> {
    let tokens = t.get("predicted_n")?.as_u64()?;
    let ms = valid_timing(t.get("predicted_ms"))?;
    let speculative = speculative_sample(t)?;
    if tokens == 0 || ms <= 0.0 || speculative.drafted == 0 || speculative.accepted > tokens {
        return None;
    }
    Some((tokens, ms, speculative))
}

#[derive(Default)]
pub(super) struct RuntimeMemoryHistory {
    pub(super) generation_totals: GenerationTotals,
    pub(super) prefill_totals: GenerationTotals,
    pub(super) speculative_totals: SpeculativeTotals,
    pub(super) mtp_observations: MtpObservations,
    pub(super) last_speculative: Option<SpeculativeSample>,
    pub(super) peaks: RuntimeMemoryPeaks,
    pub(super) latest: Option<(tokio::time::Instant, RuntimeMemorySample)>,
}

pub(super) const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const MEMORY_SAMPLE_MAX_AGE: Duration = Duration::from_secs(20);

pub(super) fn sample_process_memory(pid: u32) -> Option<(u64, u64)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    if system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    ) == 0
    {
        return None;
    }
    let process = system.process(pid)?;
    let resident = process.memory();
    let virtual_bytes = process.virtual_memory();
    if resident == 0 && virtual_bytes == 0 {
        return None;
    }
    Some((resident, virtual_bytes))
}

// Ignore invalid runtime measurements instead of replacing a valid sample.
pub(super) fn valid_timing(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
}

#[cfg(test)]
#[test]
pub(super) fn paired_mtp_observations_require_complete_consistent_timings() {
    let valid =
        json!({"predicted_n": 80, "predicted_ms": 1000, "draft_n": 100, "draft_n_accepted": 60});
    let (tokens, ms, sample) = mtp_timing_sample(&valid).unwrap();
    let mut totals = MtpObservations::default();
    totals.observe(tokens, ms, &sample);
    totals.observe(0, 1000.0, &sample);
    totals.observe(80, 0.0, &sample);
    totals.observe(
        80,
        1000.0,
        &SpeculativeSample {
            drafted: 0,
            accepted: 0,
        },
    );
    assert_eq!(
        (
            totals.generation.measured_generations,
            totals.speculation.measured_generations
        ),
        (1, 1)
    );
    assert_eq!(
        (
            totals.generation.tokens,
            totals.speculation.drafted,
            totals.speculation.accepted
        ),
        (80, 100, 60)
    );
    assert!(mtp_timing_sample(&json!({"predicted_n": 80, "predicted_ms": 1000})).is_none());
    assert!(mtp_timing_sample(
        &json!({"predicted_n": 80, "predicted_ms": 1000, "draft_n": 100, "draft_n_accepted": 90})
    )
    .is_none());
    assert!(
        mtp_timing_sample(&json!({"predicted_n": 80, "draft_n": 100, "draft_n_accepted": 60}))
            .is_none()
    );
}

#[cfg(test)]
#[test]
pub(super) fn generation_totals_use_token_counts_and_elapsed_time() {
    let mut totals = GenerationTotals::default();
    totals.observe(10, 1000.0);
    totals.observe(90, 3000.0);
    totals.observe(20, 0.0);
    totals.observe(20, f64::NAN);
    totals.observe(u64::MAX, 1.0);
    assert_eq!(
        (
            totals.measured_generations,
            totals.tokens,
            totals.milliseconds
        ),
        (2, 100, 4000.0)
    );
}

#[cfg(test)]
#[test]
pub(super) fn speculative_totals_accumulate_counts_without_partial_overflow() {
    let mut totals = SpeculativeTotals::default();
    totals.observe(&SpeculativeSample {
        drafted: 10,
        accepted: 9,
    });
    totals.observe(&SpeculativeSample {
        drafted: 90,
        accepted: 45,
    });
    assert_eq!(
        (totals.measured_generations, totals.drafted, totals.accepted),
        (2, 100, 54)
    );
    totals.observe(&SpeculativeSample {
        drafted: u64::MAX,
        accepted: 0,
    });
    assert_eq!(
        (totals.measured_generations, totals.drafted, totals.accepted),
        (2, 100, 54)
    );
}

#[cfg(test)]
#[test]
pub(super) fn speculative_sample_requires_consistent_explicit_counts() {
    assert!(speculative_sample(&json!({"draft_n": 8, "draft_n_accepted": 9})).is_none());
    assert!(speculative_sample(&json!({"draft_n": 8})).is_none());
    assert!(speculative_sample(&json!({"draft_n": -1, "draft_n_accepted": 0})).is_none());
    let sample = speculative_sample(&json!({"draft_n": 8, "draft_n_accepted": 0})).unwrap();
    assert_eq!((sample.drafted, sample.accepted), (8, 0));
}

#[cfg(test)]
#[test]
pub(super) fn runtime_timing_rejects_invalid_values() {
    assert_eq!(valid_timing(Some(&serde_json::json!(12.5))), Some(12.5));
    assert_eq!(valid_timing(Some(&serde_json::json!(0))), Some(0.0));
    assert_eq!(valid_timing(Some(&serde_json::json!(-1))), None);
    assert_eq!(valid_timing(Some(&serde_json::json!("12.5"))), None);
    assert_eq!(valid_timing(Some(&Value::Null)), None);
    assert_eq!(valid_timing(None), None);
}
