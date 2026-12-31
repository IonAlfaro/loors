//! Memory readings that are missing, ambiguous or shared.

use super::*;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::time::{Duration, Instant};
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

#[test]
fn an_unnamed_amd_igpu_takes_the_graphics_name_from_the_cpu_brand() {
    let gpu = |name: &str| GpuInfo {
        name: name.into(),
        vendor: "AMD".into(),
        vram_mb: Some(512),
    };
    let mut gpus = vec![gpu("AMD GPU (0x1586)")];
    name_integrated_gpus("AMD RYZEN AI MAX+ 392 w/ Radeon 8060S", &mut gpus);
    assert_eq!(gpus[0].name, "AMD Radeon 8060S");

    // A name the driver gave, another CPU, or a second GPU are left alone.
    let mut named = vec![gpu("AMD Radeon RX 7900 XTX")];
    name_integrated_gpus("AMD Ryzen 9 7950X3D", &mut named);
    assert_eq!(named[0].name, "AMD Radeon RX 7900 XTX");
    let mut plain = vec![gpu("AMD GPU (0x744c)")];
    name_integrated_gpus("AMD Ryzen 9 7950X3D", &mut plain);
    assert_eq!(plain[0].name, "AMD GPU (0x744c)");
    let mut two = vec![gpu("AMD GPU (0x1586)"), gpu("AMD GPU (0x744c)")];
    name_integrated_gpus("AMD RYZEN AI MAX+ 392 w/ Radeon 8060S", &mut two);
    assert_eq!(two[0].name, "AMD GPU (0x1586)");
}
