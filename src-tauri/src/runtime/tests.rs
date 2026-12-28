use super::*;
use crate::headless::RuntimeBackendKind;
use std::collections::BTreeMap;

fn asset(name: &str) -> GithubAsset {
    GithubAsset {
        name: name.into(),
        browser_download_url: String::new(),
        size: 0,
        digest: None,
    }
}

#[test]
fn reports_only_newer_compatible_builds_for_managed_runtimes() {
    let cpu_archive = if cfg!(target_os = "windows") {
        "llama-bin-win-cpu-x64.zip"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "llama-bin-macos-arm64.tar.gz"
        } else {
            "llama-bin-macos-x64.tar.gz"
        }
    } else {
        "llama-bin-ubuntu-x64.tar.gz"
    };
    let release = |tag: &str, draft, name: &str| GithubRelease {
        tag_name: tag.into(),
        draft,
        assets: vec![asset(name)],
    };
    let releases = [
        release("b1002", true, cpu_archive),
        release("b1001", false, "source.zip"),
        release("b1000", false, cpu_archive),
    ];
    let runtime = |version: &str| RuntimeInstallInfo {
        backend: RuntimeBackendKind::Cpu,
        version: version.into(),
        binary_path: String::new(),
        asset_name: cpu_archive.into(),
    };
    assert_eq!(
        available_runtime_updates(&[runtime("b999")], &releases),
        BTreeMap::from([("cpu".into(), "b1000".into())]),
    );
    for version in ["b1000", "b1001", "custom"] {
        assert!(available_runtime_updates(&[runtime(version)], &releases).is_empty());
    }
}

#[test]
fn selects_tar_gz_and_zip_assets_across_platforms() {
    let assets = vec![
        asset("llama-b5000-bin-ubuntu-rocm-x64.tar.gz"),
        asset("llama-b5000-bin-ubuntu-sycl-fp32-x64.tar.gz"),
        asset("llama-b5000-bin-ubuntu-openvino-x64.tar.gz"),
        asset("llama-b5000-bin-ubuntu-vulkan-x64.tar.gz"),
        asset("llama-b5000-bin-ubuntu-cuda-12-x64.tar.gz"),
        asset("llama-b5000-bin-ubuntu-x64.tar.gz"),
        asset("llama-b5000-bin-macos-arm64.tar.gz"),
        asset("llama-b5000-bin-win-cpu-x64.zip"),
    ];

    let linux_cpu =
        select_release_assets_for(&assets, &RuntimeBackendKind::Cpu, "linux", "x86_64").unwrap();
    assert_eq!(linux_cpu[0].name, "llama-b5000-bin-ubuntu-x64.tar.gz");

    let linux_vulkan =
        select_release_assets_for(&assets, &RuntimeBackendKind::Vulkan, "linux", "x86_64").unwrap();
    assert_eq!(
        linux_vulkan[0].name,
        "llama-b5000-bin-ubuntu-vulkan-x64.tar.gz"
    );

    let linux_cuda =
        select_release_assets_for(&assets, &RuntimeBackendKind::Cuda, "linux", "x86_64").unwrap();
    assert_eq!(
        linux_cuda[0].name,
        "llama-b5000-bin-ubuntu-cuda-12-x64.tar.gz"
    );

    let linux_rocm =
        select_release_assets_for(&assets, &RuntimeBackendKind::Rocm, "linux", "x86_64").unwrap();
    assert_eq!(linux_rocm[0].name, "llama-b5000-bin-ubuntu-rocm-x64.tar.gz");
    assert!(
        select_release_assets_for(&assets, &RuntimeBackendKind::Rocm, "windows", "x86_64")
            .is_none()
    );

    let macos_metal =
        select_release_assets_for(&assets, &RuntimeBackendKind::Metal, "macos", "aarch64").unwrap();
    assert_eq!(macos_metal[0].name, "llama-b5000-bin-macos-arm64.tar.gz");

    let win_cpu =
        select_release_assets_for(&assets, &RuntimeBackendKind::Cpu, "windows", "x86_64").unwrap();
    assert_eq!(win_cpu[0].name, "llama-b5000-bin-win-cpu-x64.zip");
}
