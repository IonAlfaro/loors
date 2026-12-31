/** The memory of this computer, measured again while the library is open, and how it is written. */

import { useEffect, useMemo, useState } from "react";
import { invoke } from "../../lib/bridge";
import { tr, type Locale } from "../../translations/translate.ts";
import type { HardwareSnapshot } from "./modelsHelpers";

export function useHardwareMemory(open: boolean, locale: Locale) {
  const [hardware, setHardware] = useState<HardwareSnapshot | null>(null);

  useEffect(() => {
    if (!open) return;
    let stopped = false;
    let pendingHardware = false;
    const refreshHardware = async () => {
      if (pendingHardware || stopped) return;
      pendingHardware = true;
      try {
        const snapshot = await invoke<HardwareSnapshot>("detect_hardware");
        if (!stopped) setHardware(snapshot);
      } catch {
        if (!stopped) setHardware(null);
      } finally {
        pendingHardware = false;
      }
    };
    void refreshHardware();
    const hardwareTimer = window.setInterval(() => void refreshHardware(), 15000);
    return () => {
      stopped = true;
      window.clearInterval(hardwareTimer);
    };
  }, [open]);

  const memoryBudget = useMemo(() => {
    if (!hardware) return { host: 0, gpu: 0, gpuMeasured: false, sharedLikely: false, metalWorkingSet: null };
    const gpuVram = Math.max(0, ...hardware.gpus.map((g) =>
      Number.isFinite(g.vram_mb) ? Math.max(0, g.vram_mb ?? 0) : 0));
    const ramGb = Number.isFinite(hardware.total_ram_mb)
      ? Math.max(0, hardware.total_ram_mb / 1024) : 0;
    // CPU/hybrid capacity is not a guarantee of full GPU offload.
    // Never add RAM and VRAM: integrated GPUs may share the same physical memory.
    const hostBudget = Math.max(0, ramGb - Math.max(4, ramGb * 0.28));
    const available = hardware.available_ram_mb;
    const currentHostBudget = typeof available === "number" && Number.isFinite(available)
      ? Math.min(hostBudget, Math.max(0, available / 1024 - 1))
      : hostBudget;
    // Backend classification is a hint, not a guarantee of GPU allocatable memory.
    const sharedLikely = hardware.shared_memory_likely ?? false;
    const free = hardware.largest_free_vram_mb;
    const gpuMeasured = typeof free === "number" && Number.isFinite(free) && free >= 0;
    const metal = hardware.metal_recommended_working_set_mb;
    const metalWorkingSet = typeof metal === "number" && Number.isFinite(metal) && metal > 0 ? metal / 1024 : null;
    return { host: currentHostBudget, gpu: (gpuMeasured ? free : gpuVram) / 1024, gpuMeasured, sharedLikely, metalWorkingSet };
  }, [hardware]);

  const ramLabel = hardware
    ? `${Math.round(hardware.total_ram_mb / 1024)} GB RAM`
    : null;
  const gpuLabel = hardware?.gpus[0]
    ? `${hardware.gpus[0].name}${
        hardware.shared_memory_likely
          ? ` · ${tr(locale, "shared memory")}`
          : hardware.gpus[0].vram_mb
            ? ` (${Math.round(hardware.gpus[0].vram_mb / 1024)} GB VRAM)`
            : ""
      }`
    : null;

  const gtt = hardware?.largest_free_gtt_mb;
  const gttLabel = typeof gtt === "number" && Number.isFinite(gtt) && gtt >= 0
    ? `${(gtt / 1024).toFixed(1)} GiB GTT ${tr(locale, "free")}` : null;

  const metalLabel = memoryBudget.metalWorkingSet != null
    ? `${memoryBudget.metalWorkingSet.toFixed(1)} GiB Metal ${tr(locale, "recommended")}` : null;

  const dxgi = hardware?.dxgi_memory_budgets ?? [];
  const fmtBudget = (value: number | null) => value == null ? "—" : `${(value / 1024).toFixed(1)} GiB`;
  const dxgiDetails = dxgi.map((adapter) =>
    `${adapter.name}: ${tr(locale, "local usage/budget")} ${fmtBudget(adapter.local_usage_mb)} / ${fmtBudget(adapter.local_budget_mb)}; ${tr(locale, "non-local")} ${fmtBudget(adapter.nonlocal_usage_mb)} / ${fmtBudget(adapter.nonlocal_budget_mb)}`
  ).join("\n");

  return {
    hardware,
    memoryBudget,
    ramLabel,
    gpuLabel,
    gttLabel,
    metalLabel,
    dxgi,
    fmtBudget,
    dxgiDetails,
  };
}
