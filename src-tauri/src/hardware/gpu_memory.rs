//! How much graphics memory is free and how much a process uses, by vendor.

#[cfg(target_os = "linux")]
use super::profile::detect_linux_drm_gpus;
#[cfg(any(target_os = "windows", windows))]
use super::profile::CREATE_NO_WINDOW;
use super::profile::{GpuInfo, CACHED_HARDWARE};
use serde::Serialize;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// Use a temporary file rather than a pipe to avoid deadlocks when the
// command fills its stdout buffer. Only consume a bounded amount of output.
pub(super) fn probe_output(command: &mut Command, timeout: Duration) -> Option<String> {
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

pub(super) fn parse_nvidia_free_vram(stdout: &str) -> Option<u64> {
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
pub(super) fn parse_amd_fdinfo(text: &str) -> Option<((String, u64), AmdProcessMemory)> {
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
pub(super) fn read_amd_process_fdinfo(root: &std::path::Path) -> Option<AmdProcessMemory> {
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

pub(super) fn parse_nvidia_process_memory(stdout: &str, pid: u32) -> Vec<NvidiaProcessMemory> {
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
    let mut command = crate::host_env::host(Command::new("nvidia-smi"));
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
pub(super) fn parse_windows_gpu_process_memory(
    stdout: &str,
    pid: u32,
) -> Vec<WindowsGpuProcessMemory> {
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
        let mut command = crate::host_env::host(Command::new("powershell.exe"));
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

pub(super) fn largest_nvidia_free_vram() -> Option<u64> {
    let mut command = crate::host_env::host(Command::new("nvidia-smi"));
    command.args([
        "--query-gpu=memory.total,memory.free",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);
    parse_nvidia_free_vram(&probe_output(&mut command, Duration::from_secs(3))?)
}

pub(super) fn detect_gpus() -> Vec<GpuInfo> {
    let mut gpus = Vec::new();

    // 1. Try nvidia-smi for exact NVIDIA GPU name and VRAM
    let mut nv_cmd = crate::host_env::host(Command::new("nvidia-smi"));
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
        let mut ps_cmd = crate::host_env::host(Command::new("powershell"));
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
