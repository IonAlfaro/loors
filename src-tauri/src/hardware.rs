use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::OnceLock;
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
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub cpu_brand: String,
    pub cpu_cores: usize,
    pub total_ram_mb: u64,
    #[serde(default)]
    pub available_ram_mb: Option<u64>,
    #[serde(default)]
    pub shared_memory_likely: bool,
    pub gpus: Vec<GpuInfo>,
    pub recommended_backend: RuntimeBackendKind,
    pub available_backends: Vec<RuntimeBackendKind>,
}

pub fn detect_hardware_profile() -> HardwareProfile {
    let mut profile = CACHED_HARDWARE.get_or_init(detect_hardware_profile_uncached).clone();
    // Cache expensive GPU probes, not the current memory availability.
    let mut sys = System::new();
    sys.refresh_memory();
    profile.available_ram_mb = Some(sys.available_memory() / (1024 * 1024));
    profile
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
    let shared_memory_likely = likely_shared_memory(&cpu_brand, &gpus, std::env::consts::OS, std::env::consts::ARCH);

    let has_nvidia = gpus
        .iter()
        .any(|g| g.vendor.eq_ignore_ascii_case("nvidia") || g.name.to_lowercase().contains("nvidia"));
    let has_any_gpu = !gpus.is_empty();

    let mut available_backends = vec![RuntimeBackendKind::Auto];
    if cfg!(target_os = "macos") {
        available_backends.push(RuntimeBackendKind::Metal);
    } else {
        if has_nvidia {
            available_backends.push(RuntimeBackendKind::Cuda);
        }
        available_backends.push(RuntimeBackendKind::Vulkan);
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
        shared_memory_likely,
        gpus,
        recommended_backend,
        available_backends,
    }
}

fn likely_shared_memory(cpu: &str, gpus: &[GpuInfo], os: &str, arch: &str) -> bool {
    if os == "macos" && arch == "aarch64" { return true; }
    let cpu = cpu.to_ascii_lowercase();
    gpus.iter().any(|gpu| {
        let name = gpu.name.to_ascii_lowercase();
        gpu.vendor.eq_ignore_ascii_case("amd") &&
            (cpu.contains("ryzen ai max") || name.contains("strix halo")
             || ["radeon 8060s", "radeon 8050s", "radeon 8040s"].iter().any(|hint| name.contains(*hint)))
    })
}

#[cfg(target_os = "linux")]
fn detect_linux_drm_gpus(gpus: &mut Vec<GpuInfo>) {
    use std::fs;
    let Ok(entries) = fs::read_dir("/sys/class/drm") else { return; };
    let mut seen = std::collections::HashSet::new();
    let nvidia_detected = gpus.iter().any(|g| g.vendor == "NVIDIA");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(card) = name.to_str().and_then(|n| n.strip_prefix("card")) else { continue; };
        if card.is_empty() || !card.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let dev = entry.path().join("device");
        let Ok(canonical) = fs::canonicalize(&dev) else { continue; };
        if !seen.insert(canonical) { continue; }
        let Ok(id) = fs::read_to_string(dev.join("vendor")) else { continue; };
        let vendor = match id.trim() {
            "0x1002" => "AMD",
            "0x8086" => "Intel",
            "0x10de" if nvidia_detected => continue,
            "0x10de" => "NVIDIA",
            _ => continue,
        };
        let vram_mb = fs::read_to_string(dev.join("mem_info_vram_total")).ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0).map(|v| v / (1024 * 1024));
        let device = fs::read_to_string(dev.join("device")).unwrap_or_default();
        let name = fs::read_to_string(dev.join("product_name")).ok()
            .map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{vendor} GPU ({})", device.trim()));
        gpus.push(GpuInfo { name, vendor: vendor.to_owned(), vram_mb });
    }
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

    if let Ok(output) = nv_cmd.output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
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
        gpus.push(GpuInfo { name: "Apple Silicon GPU".into(), vendor: "Apple".into(), vram_mb: None });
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
        if let Ok(output) = ps_cmd.output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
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
                    if vendor == "NVIDIA" && nvidia_detected { continue; }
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
    fn shared_memory_is_a_platform_hint_not_a_vram_limit() {
        let amd = GpuInfo { name: "AMD GPU".into(), vendor: "AMD".into(), vram_mb: None };
        assert!(likely_shared_memory("AMD Ryzen AI Max+ 392", &[amd.clone()], "linux", "x86_64"));
        let nvidia = GpuInfo { name: "NVIDIA discrete GPU".into(), vendor: "NVIDIA".into(), vram_mb: Some(8192) };
        assert!(likely_shared_memory("AMD Ryzen AI Max+ 392", &[nvidia.clone(), amd.clone()], "windows", "x86_64"));
        assert!(!likely_shared_memory("AMD Ryzen AI Max+ 392", &[nvidia], "windows", "x86_64"));
        assert!(!likely_shared_memory("AMD Ryzen 5 2600", &[amd], "linux", "x86_64"));
        assert!(likely_shared_memory("Apple", &[], "macos", "aarch64"));
        assert!(!likely_shared_memory("Intel", &[], "macos", "x86_64"));
    }
}
