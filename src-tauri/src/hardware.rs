use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use sysinfo::System;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static CACHED_HARDWARE: OnceLock<HardwareProfile> = OnceLock::new();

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
fn detect_dxgi_memory_budgets() -> Vec<DxgiMemoryBudget> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_MEMORY_SEGMENT_GROUP, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    };
    const MIB: u64 = 1024 * 1024;
    let mut budgets = Vec::new();
    // DXGI objects are scoped to this probe and released by the bindings.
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

fn detect_hardware_profile_uncached() -> HardwareProfile {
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

    let gpus = detect_gpus();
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
fn metal_recommended_working_set_mb() -> Option<u64> {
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
        let usage = unsafe { usage.assume_init() };
        Some(usage.ri_phys_footprint)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

fn likely_shared_memory(cpu: &str, gpus: &[GpuInfo], os: &str, arch: &str) -> bool {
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
fn largest_linux_free_vram(root: &std::path::Path) -> Option<u64> {
    largest_linux_free_region(root, "mem_info_vram_total", "mem_info_vram_used", false)
}

#[cfg(any(target_os = "linux", test))]
fn largest_linux_free_gtt(root: &std::path::Path) -> Option<u64> {
    largest_linux_free_region(root, "mem_info_gtt_total", "mem_info_gtt_used", true)
}

#[cfg(any(target_os = "linux", test))]
fn largest_linux_free_region(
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
fn detect_linux_drm_gpus(gpus: &mut Vec<GpuInfo>) {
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

// Use a temporary file rather than a pipe to avoid deadlocks when the
// command fills its stdout buffer. Only consume a bounded amount of output.
fn probe_output(command: &mut Command, timeout: Duration) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const LIMIT: u64 = 64 * 1024;
    let mut output = tempfile::tempfile().ok()?;
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(output.try_clone().ok()?))
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    output.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = Vec::new();
    output.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn parse_nvidia_free_vram(stdout: &str) -> Option<u64> {
    stdout
        .lines()
        .filter_map(|line| {
            let (total, free) = line.split_once(',')?;
            let total = total.trim().parse::<u64>().ok()?;
            let free = free.trim().parse::<u64>().ok()?;
            (total > 0 && free <= total).then_some(free)
        })
        .max()
}

/// AMDGPU reports resident memory per DRM client. Different clients may
/// share buffers, so these sums are observations, not unique physical usage.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AmdProcessMemory {
    pub vram_bytes: Option<u64>,
    pub gtt_bytes: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_amd_fdinfo(text: &str) -> Option<((String, u64), AmdProcessMemory)> {
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name.trim() == key).then(|| value.trim())
        })
    };
    if field("drm-driver")? != "amdgpu" {
        return None;
    }
    let device = field("drm-pdev")?.to_owned();
    if device.is_empty() {
        return None;
    }
    let client = field("drm-client-id")?.parse::<u64>().ok()?;
    let bytes = |key: &str| {
        let mut words = field(key)?.split_whitespace();
        let value = words.next()?.parse::<u64>().ok()?;
        let scale = match words.next()? {
            "B" => 1,
            "KiB" => 1024,
            "MiB" => 1024 * 1024,
            _ => return None,
        };
        if words.next().is_some() {
            return None;
        }
        value.checked_mul(scale)
    };
    // Prefer the modern resident counter. The legacy AMD memory key is
    // an alias, not additional usage.
    let region = |modern: &str, legacy: &str| {
        if field(modern).is_some() {
            bytes(modern)
        } else {
            bytes(legacy)
        }
    };
    let memory = AmdProcessMemory {
        vram_bytes: region("drm-resident-vram", "drm-memory-vram"),
        gtt_bytes: region("drm-resident-gtt", "drm-memory-gtt"),
    };
    Some(((device, client), memory))
}

#[cfg(any(target_os = "linux", test))]
fn read_amd_process_fdinfo(root: &std::path::Path) -> Option<AmdProcessMemory> {
    use std::{collections::HashMap, fs, io::Read};
    const MAX_FILES: usize = 1024;
    const MAX_BYTES: u64 = 64 * 1024;
    let mut clients: HashMap<(String, u64), AmdProcessMemory> = HashMap::new();
    for (index, entry) in fs::read_dir(root).ok()?.enumerate() {
        if index >= MAX_FILES {
            return None;
        }
        let entry = entry.ok()?;
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let mut text = String::new();
        // Descriptors may close while scanning; skip inaccessible entries.
        let Ok(file) = fs::File::open(entry.path()) else {
            continue;
        };
        if file.take(MAX_BYTES + 1).read_to_string(&mut text).is_err()
            || text.len() as u64 > MAX_BYTES
        {
            continue;
        }
        let Some((id, memory)) = parse_amd_fdinfo(&text) else {
            continue;
        };
        let saved = clients.entry(id).or_default();
        saved.vram_bytes = saved.vram_bytes.max(memory.vram_bytes);
        saved.gtt_bytes = saved.gtt_bytes.max(memory.gtt_bytes);
    }
    if clients.is_empty() {
        return None;
    }
    // A region is unknown if any observed client lacks its counter.
    let vram_bytes = clients
        .values()
        .try_fold(0u64, |sum, m| sum.checked_add(m.vram_bytes?));
    let gtt_bytes = clients
        .values()
        .try_fold(0u64, |sum, m| sum.checked_add(m.gtt_bytes?));
    if vram_bytes.is_none() && gtt_bytes.is_none() {
        return None;
    }
    Some(AmdProcessMemory {
        vram_bytes,
        gtt_bytes,
    })
}

pub(crate) fn amd_process_memory(pid: u32) -> Option<AmdProcessMemory> {
    #[cfg(target_os = "linux")]
    {
        read_amd_process_fdinfo(std::path::Path::new(&format!("/proc/{pid}/fdinfo")))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaProcessMemory {
    pub gpu_uuid: String,
    pub used_bytes: Option<u64>,
}

fn parse_nvidia_process_memory(stdout: &str, pid: u32) -> Vec<NvidiaProcessMemory> {
    use std::collections::BTreeMap;
    let mut devices: BTreeMap<String, Option<u64>> = BTreeMap::new();
    for line in stdout.lines() {
        let mut fields = line.split(',').map(str::trim);
        let Some(uuid) = fields.next() else {
            continue;
        };
        if !uuid.starts_with("GPU-") && !uuid.starts_with("MIG-") {
            continue;
        }
        if fields.next().and_then(|v| v.parse::<u32>().ok()) != Some(pid) {
            continue;
        }
        let bytes = fields
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .and_then(|mib| mib.checked_mul(1024 * 1024));
        if fields.next().is_some() {
            continue;
        }
        // Repeated UUIDs can represent MIG or ambiguous driver reporting.
        // Do not sum potentially overlapping entries or guess their usage.
        devices
            .entry(uuid.to_owned())
            .and_modify(|previous| *previous = None)
            .or_insert(bytes);
    }
    devices
        .into_iter()
        .map(|(gpu_uuid, used_bytes)| NvidiaProcessMemory {
            gpu_uuid,
            used_bytes,
        })
        .collect()
}

pub(crate) fn nvidia_process_memory(pid: u32) -> Vec<NvidiaProcessMemory> {
    // Reuse cached adapter discovery. Do not start a GPU utility every
    // five seconds on systems without a detected NVIDIA device.
    if !CACHED_HARDWARE.get().is_some_and(|profile| {
        profile
            .gpus
            .iter()
            .any(|gpu| gpu.vendor.eq_ignore_ascii_case("nvidia"))
    }) {
        return Vec::new();
    }
    let mut command = Command::new("nvidia-smi");
    command.args([
        "--query-compute-apps=gpu_uuid,pid,used_memory",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);
    probe_output(&mut command, Duration::from_secs(3))
        .map_or_else(Vec::new, |stdout| parse_nvidia_process_memory(&stdout, pid))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsGpuProcessMemory {
    pub adapter_id: String,
    pub dedicated_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
}

#[cfg(any(windows, test))]
fn parse_windows_gpu_process_memory(stdout: &str, pid: u32) -> Vec<WindowsGpuProcessMemory> {
    use std::collections::BTreeMap;
    let prefix = format!("pid_{pid}_");
    let mut devices: BTreeMap<String, WindowsGpuProcessMemory> = BTreeMap::new();
    for line in stdout.lines() {
        let mut columns = line.trim().split(',').map(str::trim);
        let Some(id) = columns.next().and_then(|name| name.strip_prefix(&prefix)) else {
            continue;
        };
        let fields: Vec<_> = id.split('_').collect();
        if fields.len() != 5
            || fields[0] != "luid"
            || fields[3] != "phys"
            || !fields[1..3].iter().all(|field| {
                field
                    .strip_prefix("0x")
                    .is_some_and(|hex| u32::from_str_radix(hex, 16).is_ok())
            })
            || fields[4].parse::<u32>().is_err()
        {
            continue;
        }
        let dedicated_bytes = columns.next().and_then(|v| v.parse::<u64>().ok());
        let shared_bytes = columns.next().and_then(|v| v.parse::<u64>().ok());
        if columns.next().is_some() {
            continue;
        }
        if devices.len() >= 64 && !devices.contains_key(id) {
            return Vec::new();
        }
        devices
            .entry(id.to_owned())
            .and_modify(|previous| {
                // Duplicate counter instances are ambiguous, not additive.
                previous.dedicated_bytes = None;
                previous.shared_bytes = None;
            })
            .or_insert(WindowsGpuProcessMemory {
                adapter_id: id.to_owned(),
                dedicated_bytes,
                shared_bytes,
            });
    }
    devices.into_values().collect()
}

pub(crate) fn windows_gpu_process_memory(pid: u32) -> Vec<WindowsGpuProcessMemory> {
    #[cfg(windows)]
    {
        // WMI property names are independent of localized PerfMon names.
        // Only a numeric child PID is interpolated into the fixed query.
        let script = format!(
            r#"
$ErrorActionPreference = 'Stop'
$rows = Get-CimInstance -ClassName Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name LIKE 'pid_{pid}_%'" -Property Name,DedicatedUsage,SharedUsage
foreach ($row in $rows) {{
  [Console]::WriteLine(('{{0}},{{1}},{{2}}') -f $row.Name, $row.DedicatedUsage, $row.SharedUsage)
}}
"#
        );
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        command.creation_flags(CREATE_NO_WINDOW);
        probe_output(&mut command, Duration::from_secs(3)).map_or_else(Vec::new, |stdout| {
            parse_windows_gpu_process_memory(&stdout, pid)
        })
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Vec::new()
    }
}

fn largest_nvidia_free_vram() -> Option<u64> {
    let mut command = Command::new("nvidia-smi");
    command.args([
        "--query-gpu=memory.total,memory.free",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);
    parse_nvidia_free_vram(&probe_output(&mut command, Duration::from_secs(3))?)
}

fn detect_gpus() -> Vec<GpuInfo> {
    let mut gpus = Vec::new();

    // 1. Try nvidia-smi for exact NVIDIA GPU name and VRAM
    let mut nv_cmd = Command::new("nvidia-smi");
    nv_cmd.args([
        "--query-gpu=name,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(target_os = "windows")]
    nv_cmd.creation_flags(CREATE_NO_WINDOW);

    if let Some(stdout) = probe_output(&mut nv_cmd, Duration::from_secs(3)) {
        {
            for line in stdout.lines() {
                let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
                if let Some(name) = parts.first() {
                    if !name.is_empty() {
                        let vram_mb = parts.get(1).and_then(|v| v.parse::<u64>().ok());
                        gpus.push(GpuInfo {
                            name: (*name).to_string(),
                            vendor: "NVIDIA".to_string(),
                            vram_mb,
                        });
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    detect_linux_drm_gpus(&mut gpus);

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if gpus.is_empty() {
        gpus.push(GpuInfo {
            name: "Apple Silicon GPU".into(),
            vendor: "Apple".into(),
            vram_mb: None,
        });
    }

    // NVIDIA's utility only reports NVIDIA adapters. Always enumerate Windows
    // video controllers as well, including integrated GPUs on hybrid systems.
    #[cfg(target_os = "windows")]
    {
        let nvidia_detected = gpus.iter().any(|g| g.vendor.eq_ignore_ascii_case("nvidia"));
        let mut ps_cmd = Command::new("powershell");
        ps_cmd
            .args([
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name",
            ])
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(stdout) = probe_output(&mut ps_cmd, Duration::from_secs(8)) {
            {
                for line in stdout.lines() {
                    let name = line.trim();
                    if name.is_empty() {
                        continue;
                    }
                    let lower = name.to_lowercase();
                    let vendor = if lower.contains("nvidia") {
                        "NVIDIA"
                    } else if lower.contains("amd") || lower.contains("radeon") {
                        "AMD"
                    } else if lower.contains("intel") {
                        "Intel"
                    } else {
                        "Other"
                    };
                    // Keep NVIDIA entries from nvidia-smi, which include VRAM,
                    // rather than duplicate them with less informative WMI entries.
                    if vendor == "NVIDIA" && nvidia_detected {
                        continue;
                    }
                    gpus.push(GpuInfo {
                        name: name.to_string(),
                        vendor: vendor.to_string(),
                        vram_mb: None,
                    });
                }
            }
        }
    }

    gpus
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    #[test]
    fn nvidia_free_vram_rejects_invalid_and_unavailable_counters() {
        assert_eq!(
            parse_nvidia_free_vram("24576, 4096\n16384, 12288\n"),
            Some(12288)
        );
        assert_eq!(parse_nvidia_free_vram("8192, 0\n"), Some(0));
        assert_eq!(
            parse_nvidia_free_vram("8192, [N/A]\n0, 0\n1024, 2048\n"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn hardware_probe_times_out_instead_of_waiting_for_hung_command() {
        let mut command = Command::new("sleep");
        command.arg("5");
        let start = Instant::now();
        assert!(probe_output(&mut command, Duration::from_millis(50)).is_none());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn free_vram_uses_largest_measured_adapter_and_preserves_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(largest_linux_free_vram(root), None);
        let adapter = |name: &str, total: u64, used: u64| {
            let device = root.join(name).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("mem_info_vram_total"), total.to_string()).unwrap();
            std::fs::write(device.join("mem_info_vram_used"), used.to_string()).unwrap();
        };
        let mib = 1024 * 1024;
        adapter("card0", 16 * mib, 8 * mib);
        adapter("card1", 32 * mib, 20 * mib);
        adapter("card1-DP-1", 100 * mib, 0);
        adapter("card2", 4 * mib, 5 * mib);
        assert_eq!(largest_linux_free_vram(root), Some(12));
        std::fs::remove_dir_all(root.join("card0")).unwrap();
        std::fs::remove_dir_all(root.join("card1")).unwrap();
        assert_eq!(largest_linux_free_vram(root), Some(0));
    }

    #[test]
    fn windows_gpu_memory_matches_exact_pid_and_preserves_unknowns() {
        let rows = parse_windows_gpu_process_memory(
            "pid_42_luid_0x00000000_0x00000001_phys_0,1024,2048\npid_420_luid_0x0_0x2_phys_0,99,99\npid_42_luid_0x0_0x3_phys_0,,0\npid_42_luid_0x0_0x4_phys_0,1,2\npid_42_luid_0x0_0x4_phys_0,1,2\n", 42);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].dedicated_bytes, Some(1024));
        assert_eq!(rows[0].shared_bytes, Some(2048));
        assert_eq!(rows[1].dedicated_bytes, None);
        assert_eq!(rows[1].shared_bytes, Some(0));
        assert_eq!(rows[2].dedicated_bytes, None);
        assert_eq!(rows[2].shared_bytes, None);
        assert!(parse_windows_gpu_process_memory("pid_42_bad,1,2", 42).is_empty());
    }

    #[test]
    fn nvidia_process_memory_preserves_unknown_and_ambiguous_values() {
        let rows = parse_nvidia_process_memory(
            "GPU-a, 42, 1024\nGPU-b, 42, [N/A]\nGPU-c, 99, 4096\nGPU-d, 42, 0\nGPU-e, 42, 512\nGPU-e, 42, 512\nGPU-f, 42, 18446744073709551615\n", 42);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].gpu_uuid, "GPU-a");
        assert_eq!(rows[0].used_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(rows[1].used_bytes, None);
        assert_eq!(rows[2].used_bytes, Some(0));
        assert_eq!(rows[3].used_bytes, None);
        assert_eq!(rows[4].used_bytes, None);
        assert!(parse_nvidia_process_memory("", 42).is_empty());
    }

    #[test]
    fn amd_fdinfo_deduplicates_clients_and_prefers_resident_counters() {
        let dir = tempfile::tempdir().unwrap();
        let base = "drm-driver: amdgpu\ndrm-pdev: 0000:01:00.0\ndrm-client-id: 7\n";
        let info = format!(
            "{base}drm-resident-vram: 8 KiB\ndrm-memory-vram: 999 KiB\ndrm-memory-gtt: 16 KiB\n"
        );
        std::fs::write(dir.path().join("3"), &info).unwrap();
        std::fs::write(dir.path().join("4"), &info).unwrap();
        std::fs::write(
            dir.path().join("5"),
            info.replace("client-id: 7", "client-id: 8"),
        )
        .unwrap();
        std::fs::write(dir.path().join("6"), info.replace("amdgpu", "i915")).unwrap();
        let memory = read_amd_process_fdinfo(dir.path()).unwrap();
        assert_eq!(memory.vram_bytes, Some(16 * 1024));
        assert_eq!(memory.gtt_bytes, Some(32 * 1024));
        std::fs::write(
            dir.path().join("7"),
            format!("{base}drm-resident-vram: 4 KiB\n").replace("client-id: 7", "client-id: 9"),
        )
        .unwrap();
        let memory = read_amd_process_fdinfo(dir.path()).unwrap();
        assert_eq!(memory.vram_bytes, Some(20 * 1024));
        assert_eq!(memory.gtt_bytes, None);
    }

    #[test]
    fn amd_gtt_is_reported_separately_and_not_summed_across_adapters() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(largest_linux_free_gtt(root), None);
        let mib = 1024 * 1024u64;
        for (name, vendor, total, used) in [
            ("card0", "0x1002", 32, 12),
            ("card1", "0x1002", 24, 8),
            ("card2", "0x8086", 64, 1),
        ] {
            let device = root.join(name).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("vendor"), vendor).unwrap();
            std::fs::write(device.join("mem_info_gtt_total"), (total * mib).to_string()).unwrap();
            std::fs::write(device.join("mem_info_gtt_used"), (used * mib).to_string()).unwrap();
        }
        assert_eq!(largest_linux_free_gtt(root), Some(20));
        assert_eq!(largest_linux_free_vram(root), None);
    }

    #[test]
    fn shared_memory_is_a_platform_hint_not_a_vram_limit() {
        let amd = GpuInfo {
            name: "AMD GPU".into(),
            vendor: "AMD".into(),
            vram_mb: None,
        };
        assert!(likely_shared_memory(
            "AMD Ryzen AI Max+ 392",
            std::slice::from_ref(&amd),
            "linux",
            "x86_64"
        ));
        let nvidia = GpuInfo {
            name: "NVIDIA discrete GPU".into(),
            vendor: "NVIDIA".into(),
            vram_mb: Some(8192),
        };
        assert!(likely_shared_memory(
            "AMD Ryzen AI Max+ 392",
            &[nvidia.clone(), amd.clone()],
            "windows",
            "x86_64"
        ));
        assert!(!likely_shared_memory(
            "AMD Ryzen AI Max+ 392",
            &[nvidia],
            "windows",
            "x86_64"
        ));
        assert!(!likely_shared_memory(
            "AMD Ryzen 5 2600",
            &[amd],
            "linux",
            "x86_64"
        ));
        assert!(likely_shared_memory("Apple", &[], "macos", "aarch64"));
        assert!(!likely_shared_memory("Intel", &[], "macos", "x86_64"));
        let intel = |name: &str| GpuInfo {
            name: name.into(),
            vendor: "Intel".into(),
            vram_mb: None,
        };
        assert!(likely_shared_memory(
            "Intel Core",
            &[intel("Intel UHD Graphics 770")],
            "windows",
            "x86_64"
        ));
        assert!(!likely_shared_memory(
            "Intel Core",
            &[intel("Intel Arc A770")],
            "windows",
            "x86_64"
        ));
        assert!(!likely_shared_memory(
            "Intel Core",
            &[intel("Intel Iris Xe MAX Graphics")],
            "windows",
            "x86_64"
        ));
        let apu = GpuInfo {
            name: "AMD Radeon 780M".into(),
            vendor: "AMD".into(),
            vram_mb: None,
        };
        assert!(likely_shared_memory(
            "AMD Ryzen 7",
            &[apu],
            "linux",
            "x86_64"
        ));
    }
}
