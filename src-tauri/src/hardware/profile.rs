//! Detects the hardware and picks the runtime that suits it.

use super::gpu_memory::{detect_gpus, largest_nvidia_free_vram};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use sysinfo::System;

#[cfg(target_os = "windows")]
pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(super) static CACHED_HARDWARE: OnceLock<HardwareProfile> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeBackendKind {
    Auto,
    Cuda,
    Vulkan,
    /// AMD ROCm/HIP build of llama.cpp. Linux only; requires the ROCm libraries on the host.
    Rocm,
    Metal,
    Cpu,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: String,
    pub vram_mb: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DxgiMemoryBudget {
    pub name: String,
    pub local_budget_mb: Option<u64>,
    pub local_usage_mb: Option<u64>,
    pub nonlocal_budget_mb: Option<u64>,
    pub nonlocal_usage_mb: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub cpu_brand: String,
    pub cpu_cores: usize,
    pub total_ram_mb: u64,
    #[serde(default)]
    pub available_ram_mb: Option<u64>,
    /// Largest measured free VRAM on a single adapter, not a sum.
    /// None means the driver did not expose usable counters.
    #[serde(default)]
    pub largest_free_vram_mb: Option<u64>,
    /// Largest free AMD GTT region, reported separately from VRAM and RAM.
    /// This is a driver counter, not an allocation guarantee.
    #[serde(default)]
    pub largest_free_gtt_mb: Option<u64>,
    /// Metal's recommended resource working-set size, not free memory.
    #[serde(default)]
    pub metal_recommended_working_set_mb: Option<u64>,
    /// Per-adapter, per-process DXGI budgets. Not system-wide free VRAM.
    #[serde(default)]
    pub dxgi_memory_budgets: Vec<DxgiMemoryBudget>,
    #[serde(default)]
    pub shared_memory_likely: bool,
    pub gpus: Vec<GpuInfo>,
    pub recommended_backend: RuntimeBackendKind,
    pub available_backends: Vec<RuntimeBackendKind>,
}

pub fn detect_hardware_profile() -> HardwareProfile {
    let mut profile = CACHED_HARDWARE
        .get_or_init(detect_hardware_profile_uncached)
        .clone();
    // Cache expensive GPU probes, not the current memory availability.
    let mut sys = System::new();
    sys.refresh_memory();
    profile.available_ram_mb = Some(sys.available_memory() / (1024 * 1024));
    #[cfg(target_os = "linux")]
    {
        let root = std::path::Path::new("/sys/class/drm");
        profile.largest_free_vram_mb = largest_linux_free_vram(root);
        profile.largest_free_gtt_mb = largest_linux_free_gtt(root);
    }
    if profile
        .gpus
        .iter()
        .any(|gpu| gpu.vendor.eq_ignore_ascii_case("nvidia"))
    {
        profile.largest_free_vram_mb = profile.largest_free_vram_mb.max(largest_nvidia_free_vram());
    }
    #[cfg(windows)]
    {
        profile.dxgi_memory_budgets = detect_dxgi_memory_budgets();
    }
    profile
}

#[cfg(windows)]
pub(super) fn detect_dxgi_memory_budgets() -> Vec<DxgiMemoryBudget> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_MEMORY_SEGMENT_GROUP, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    };
    const MIB: u64 = 1024 * 1024;
    let mut budgets = Vec::new();
    // DXGI objects are scoped to this probe and released by the bindings.
    // SAFETY: the DXGI factory and adapters are COM objects owned by the safe `windows` bindings, used only inside this probe and released when dropped.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return budgets;
        };
        for index in 0..64u32 {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() else {
                continue;
            };
            let query = |segment: DXGI_MEMORY_SEGMENT_GROUP| -> (Option<u64>, Option<u64>) {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter3.QueryVideoMemoryInfo(0, segment, &mut info).is_ok() {
                    (Some(info.Budget / MIB), Some(info.CurrentUsage / MIB))
                } else {
                    (None, None)
                }
            };
            let (local_budget_mb, local_usage_mb) = query(DXGI_MEMORY_SEGMENT_GROUP_LOCAL);
            let (nonlocal_budget_mb, nonlocal_usage_mb) =
                query(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL);
            if local_budget_mb.is_none() && nonlocal_budget_mb.is_none() {
                continue;
            }
            let end = desc
                .Description
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(desc.Description.len());
            budgets.push(DxgiMemoryBudget {
                name: String::from_utf16_lossy(&desc.Description[..end]),
                local_budget_mb,
                local_usage_mb,
                nonlocal_budget_mb,
                nonlocal_usage_mb,
            });
        }
    }
    budgets
}

pub(super) fn detect_hardware_profile_uncached() -> HardwareProfile {
    let mut sys = System::new_all();
    sys.refresh_cpu_all();
    sys.refresh_memory();

    let cpu_brand = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown CPU".to_string());

    let cpu_cores = sys.cpus().len();
    let total_ram_mb = sys.total_memory() / (1024 * 1024);

    let mut gpus = detect_gpus();
    name_integrated_gpus(&cpu_brand, &mut gpus);
    let shared_memory_likely = likely_shared_memory(
        &cpu_brand,
        &gpus,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );

    let has_nvidia = gpus.iter().any(|g| {
        g.vendor.eq_ignore_ascii_case("nvidia") || g.name.to_lowercase().contains("nvidia")
    });
    let has_amd = gpus
        .iter()
        .any(|g| g.vendor.eq_ignore_ascii_case("amd") || g.name.to_lowercase().contains("radeon"));
    let has_any_gpu = !gpus.is_empty();

    let mut available_backends = vec![RuntimeBackendKind::Auto];
    if cfg!(target_os = "macos") {
        available_backends.push(RuntimeBackendKind::Metal);
    } else {
        if has_nvidia {
            available_backends.push(RuntimeBackendKind::Cuda);
        }
        available_backends.push(RuntimeBackendKind::Vulkan);
        // ROCm is opt-in: offered only on Linux with an AMD GPU, never auto-recommended
        // (Vulkan works without installing the ROCm stack).
        if cfg!(target_os = "linux") && has_amd {
            available_backends.push(RuntimeBackendKind::Rocm);
        }
    }
    available_backends.push(RuntimeBackendKind::Cpu);

    let recommended_backend = if cfg!(target_os = "macos") {
        RuntimeBackendKind::Metal
    } else if has_nvidia {
        RuntimeBackendKind::Cuda
    } else if has_any_gpu {
        RuntimeBackendKind::Vulkan
    } else {
        RuntimeBackendKind::Cpu
    };

    HardwareProfile {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_brand,
        cpu_cores,
        total_ram_mb,
        available_ram_mb: Some(sys.available_memory() / (1024 * 1024)),
        largest_free_vram_mb: None,
        largest_free_gtt_mb: None,
        metal_recommended_working_set_mb: {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                metal_recommended_working_set_mb()
            }
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            {
                None
            }
        },
        dxgi_memory_budgets: Vec::new(),
        shared_memory_likely,
        gpus,
        recommended_backend,
        available_backends,
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn metal_recommended_working_set_mb() -> Option<u64> {
    use objc2::{
        msg_send,
        rc::{autoreleasepool, Retained},
        runtime::{AnyObject, Bool},
        sel,
    };
    #[link(name = "Metal", kind = "framework")]
    extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut AnyObject;
    }
    // Metal's default-device lookup also requires CoreGraphics, including
    // for the headless CLI.
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {}
    // SAFETY: MTLCreateSystemDefaultDevice takes no arguments and returns an owned reference or
    // null (null is handled by `?`); the Objective-C messages are sent to that live device with
    // selectors it was checked to support, inside an autorelease pool.
    autoreleasepool(|_| unsafe {
        // MTLCreateSystemDefaultDevice follows the Create ownership rule.
        let device = Retained::from_raw(MTLCreateSystemDefaultDevice())?;
        let supported: Bool =
            msg_send![&*device, respondsToSelector: sel!(recommendedMaxWorkingSetSize)];
        if !supported.as_bool() {
            return None;
        }
        let bytes: u64 = msg_send![&*device, recommendedMaxWorkingSetSize];
        let mib = bytes / (1024 * 1024);
        (mib > 0).then_some(mib)
    })
}

/// Darwin's per-process physical footprint is a unified-memory accounting
/// metric, not a Metal-only allocation counter. No task port or elevated
/// privileges are requested; unavailable measurements stay unknown.
pub(crate) fn macos_process_footprint(pid: u32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let pid = i32::try_from(pid).ok().filter(|&pid| pid > 0)?;
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
        // SAFETY: RUSAGE_INFO_V0 writes the matching rusage_info_v0 layout;
        // the buffer is writable, aligned and initialized only on success.
        let result =
            unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast()) };
        if result != 0 {
            return None;
        }
        // SAFETY: proc_pid_rusage returned 0 just above, which means it fully initialised the
        // buffer.
        let usage = unsafe { usage.assume_init() };
        Some(usage.ri_phys_footprint)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

/// Linux leaves the product name of many AMD integrated GPUs empty, so detection falls back to
/// "AMD GPU (0x1586)". The CPU brand of those chips names the graphics ("... w/ Radeon 8060S"):
/// use it, which also lets the shared-memory hints below recognise the chip.
pub(super) fn name_integrated_gpus(cpu: &str, gpus: &mut [GpuInfo]) {
    let Some(at) = cpu.find(" w/ ") else { return };
    let graphics = cpu[at + 4..].trim();
    if !graphics.to_ascii_lowercase().starts_with("radeon") || gpus.len() != 1 {
        return;
    }
    let gpu = &mut gpus[0];
    if gpu.vendor == "AMD" && gpu.name.starts_with("AMD GPU (") {
        gpu.name = format!("AMD {graphics}");
    }
}

pub(super) fn likely_shared_memory(cpu: &str, gpus: &[GpuInfo], os: &str, arch: &str) -> bool {
    if os == "macos" && arch == "aarch64" {
        return true;
    }
    let cpu = cpu.to_ascii_lowercase();
    gpus.iter().any(|gpu| {
        let name = gpu.name.to_ascii_lowercase();
        let amd = gpu.vendor.eq_ignore_ascii_case("amd");
        let intel = gpu.vendor.eq_ignore_ascii_case("intel");
        (amd && (cpu.contains("ryzen ai max")
            || name.contains("strix halo")
            || [
                "radeon 8060s",
                "radeon 8050s",
                "radeon 8040s",
                "radeon 780m",
                "radeon 760m",
                "radeon 740m",
                "radeon 890m",
                "radeon 880m",
                "radeon 860m",
                "radeon 840m",
                "radeon 680m",
                "radeon 660m",
            ]
            .iter()
            .any(|hint| name.contains(*hint))))
            || (intel
                && [
                    "uhd graphics",
                    "hd graphics",
                    "iris xe graphics",
                    "iris plus graphics",
                    "iris pro graphics",
                ]
                .iter()
                .any(|hint| name.contains(*hint))
                && !name.contains("iris xe max"))
            || ((amd || intel) && name.contains("integrated"))
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn largest_linux_free_vram(root: &std::path::Path) -> Option<u64> {
    largest_linux_free_region(root, "mem_info_vram_total", "mem_info_vram_used", false)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn largest_linux_free_gtt(root: &std::path::Path) -> Option<u64> {
    largest_linux_free_region(root, "mem_info_gtt_total", "mem_info_gtt_used", true)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn largest_linux_free_region(
    root: &std::path::Path,
    total_file: &str,
    used_file: &str,
    amd_only: bool,
) -> Option<u64> {
    use std::fs;
    let mut seen = std::collections::HashSet::new();
    let mut largest = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        let Some(card) = name.to_str().and_then(|name| name.strip_prefix("card")) else {
            continue;
        };
        if card.is_empty() || !card.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let device = entry.path().join("device");
        let Ok(canonical) = fs::canonicalize(&device) else {
            continue;
        };
        if !seen.insert(canonical) {
            continue;
        }
        let read = |name: &str| -> Option<u64> {
            fs::read_to_string(device.join(name))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        if amd_only
            && fs::read_to_string(device.join("vendor"))
                .ok()
                .as_deref()
                .map(str::trim)
                != Some("0x1002")
        {
            continue;
        }
        let (Some(total), Some(used)) = (read(total_file), read(used_file)) else {
            continue;
        };
        if total == 0 {
            continue;
        }
        // Usage can temporarily exceed total, so clamp rather than underflow.
        let free = total.saturating_sub(used) / (1024 * 1024);
        largest = Some(largest.map_or(free, |previous: u64| previous.max(free)));
    }
    largest
}

#[cfg(target_os = "linux")]
pub(super) fn detect_linux_drm_gpus(gpus: &mut Vec<GpuInfo>) {
    use std::fs;
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return;
    };
    let mut seen = std::collections::HashSet::new();
    let nvidia_detected = gpus.iter().any(|g| g.vendor == "NVIDIA");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(card) = name.to_str().and_then(|n| n.strip_prefix("card")) else {
            continue;
        };
        if card.is_empty() || !card.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let dev = entry.path().join("device");
        let Ok(canonical) = fs::canonicalize(&dev) else {
            continue;
        };
        if !seen.insert(canonical) {
            continue;
        }
        let Ok(id) = fs::read_to_string(dev.join("vendor")) else {
            continue;
        };
        let vendor = match id.trim() {
            "0x1002" => "AMD",
            "0x8086" => "Intel",
            "0x10de" if nvidia_detected => continue,
            "0x10de" => "NVIDIA",
            _ => continue,
        };
        let vram_mb = fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
            .map(|v| v / (1024 * 1024));
        let device = fs::read_to_string(dev.join("device")).unwrap_or_default();
        let name = fs::read_to_string(dev.join("product_name"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{vendor} GPU ({})", device.trim()));
        gpus.push(GpuInfo {
            name,
            vendor: vendor.to_owned(),
            vram_mb,
        });
    }
}
