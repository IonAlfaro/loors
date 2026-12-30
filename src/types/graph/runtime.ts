/** The hardware and the llama.cpp runtime, as the backend describes them. */



export type RuntimeBackendKind = "auto" | "cuda" | "vulkan" | "rocm" | "metal" | "cpu";

export interface GpuInfo {
  name: string;
  vendor: string;
  vram_mb: number | null;
}

export interface DxgiMemoryBudget {
  name: string;
  local_budget_mb: number | null;
  local_usage_mb: number | null;
  nonlocal_budget_mb: number | null;
  nonlocal_usage_mb: number | null;
}

export interface HardwareProfile {
  os: string;
  arch: string;
  cpu_brand: string;
  cpu_cores: number;
  total_ram_mb: number;
  available_ram_mb?: number | null;
  largest_free_vram_mb?: number | null;
  largest_free_gtt_mb?: number | null;
  metal_recommended_working_set_mb?: number | null;
  dxgi_memory_budgets?: DxgiMemoryBudget[];
  shared_memory_likely?: boolean;
  gpus: GpuInfo[];
  recommended_backend: RuntimeBackendKind;
  available_backends: RuntimeBackendKind[];
}

export interface RuntimeInstallInfo {
  backend: RuntimeBackendKind;
  version: string;
  binary_path: string;
  asset_name: string;
}

export interface RuntimeStatusSnapshot {
  install_dir: string;
  installed: RuntimeInstallInfo[];
  custom_binary_path?: string | null;
  /** The installed backend "Auto" runs on (the recommended one when installed). */
  auto_backend?: RuntimeBackendKind | null;
}

export interface RuntimeDownloadEvent {
  backend: RuntimeBackendKind;
  stage: "fetching_release" | "downloading" | "extracting" | "done";
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  /** What the stage works on: the backend, the file or the version installed. */
  detail: string;
}

export interface ModelLoadProgressEvent {
  stage: "unloading" | "starting" | "loading" | "ready" | "error" | "unloaded" | string;
  model_name: string;
  percent: number | null;
  message: string;
}
