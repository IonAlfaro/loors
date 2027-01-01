/** State of the load options of a model, and saving them as its profile. */

import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { explainLoadFailure, type LoadFailure } from "./loadFailure";
import { isAuxiliaryModel, isCloudModelPath, isLocalProjector, isSpeechModel, parseGgufMetadata, type HardwareProfile, type LocalModelFile, type ModelTuningProfile } from "../../types/graph";
import { translator } from "../../translations/translate.ts";


export const DEFAULT_PROFILE: ModelTuningProfile = {
  contextSize: 0,
  agentParallelism: 0,
  compactAtTokens: 0,
  cacheTypeK: "f16",
  cacheTypeV: "f16",
  flashAttn: true,
  gpuLayers: -2,
  batchSize: 2048,
  ubatchSize: 512,
  threads: 0,
  mlock: false,
  noMmap: false,
  extraArgs: "",
  temperature: 0.2,
  topP: 0.95,
  minP: 0.05,
  repeatPenalty: 1.05,
  maxTokens: 0,
  seed: -1,
  mmprojPath: "",
};

export const KV_TYPES = ["f16", "q8_0", "q5_0", "q4_0", "iq4_nl"];

export interface WindowsGpuMemory {
  adapterId: string;
  dedicatedBytes: number | null;
  sharedBytes: number | null;
}

export interface RuntimeMemorySample {
  modelPath: string;
  pid: number;
  residentBytes: number;
  virtualBytes: number;
  macosPhysicalFootprintBytes?: number | null;
  amdGpuMemory?: { vramBytes: number | null; gttBytes: number | null } | null;
  nvidiaGpuMemory?: { gpuUuid: string; usedBytes: number | null }[];
  windowsGpuMemory?: WindowsGpuMemory[];
  contextSize: number;
  buffers?: { weightsBytes: number; contextBytes: number; computeBytes: number };
  effectiveUbatchSize?: number;
  memoryRetryUsed?: boolean;
  mtpEnabled?: boolean;
  moeOffloadMode?: string;
  moeRequestedCpuLayers?: number | null;
  moeRequestedExpertWeightBytes?: number | null;
  lastSpeculative?: { drafted: number; accepted: number } | null;
  speculativeTotals?: { measuredGenerations: number; drafted: number; accepted: number };
  mtpObservations?: {
    generation: { measuredGenerations: number; tokens: number; milliseconds: number };
    speculation: { measuredGenerations: number; drafted: number; accepted: number };
  };
  generationTotals?: { measuredGenerations: number; tokens: number; milliseconds: number };
  prefillTotals?: { measuredGenerations: number; tokens: number; milliseconds: number };
  peaks?: {
    sampleCount: number;
    residentBytes: number;
    virtualBytes: number;
    macosPhysicalFootprintBytes?: number | null;
    amdVramBytes: number | null;
    amdGttBytes: number | null;
    nvidiaBytesByUuid: Record<string, number>;
    windowsGpuByAdapter?: Record<string, WindowsGpuMemory>;
  };
}

export interface ModelMemoryEstimate {
  weightBytes: number | null;
  kvBytesPerToken: number | null;
  hybridAttentionKvBytesPerToken?: number | null;
  /** Upper bound for an architecture without an exact layout; shown as a range, never used to plan a load. */
  approxKvBytesPerToken?: number | null;
  approxRecurrentReservedBytes?: number | null;
  recurrentBytesPerSequence?: number | null;
  recurrentSequenceReserve?: number | null;
  recurrentReservedBytes?: number | null;
  contextLimit: number | null;
  hostKvContextBudget?: number | null;
  autoContextSize: number;
}



export function useModelTuningState() {
  const { locale } = useI18n();
  const L = translator(locale);
  const modelPath = useGraphStore((s) => s.tuningModalModelPath);
  const openTuningModal = useGraphStore((s) => s.openTuningModal);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const activeModelPath = useGraphStore((s) => s.activeModelPath);
  const setActiveModelPath = useGraphStore((s) => s.setActiveModelPath);

  const [models, setModels] = useState<LocalModelFile[]>([]);
  const [activePath, setActivePath] = useState("");
  const [profile, setProfile] = useState<ModelTuningProfile>(DEFAULT_PROFILE);
  const [hw, setHw] = useState<HardwareProfile | null>(null);
  const [memoryResult, setMemoryResult] = useState<{ key: string; value: ModelMemoryEstimate } | null>(null);
  const [runtimeMemory, setRuntimeMemory] = useState<RuntimeMemorySample | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [loadedProfilePath, setLoadedProfilePath] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  // The sheet stays open during a reload, but it can be closed and opened again meanwhile: this keeps
  // the settings being tried, and why they failed. Only settings that load are saved.
  const attempt = useRef<{ sheet: string; path: string; profile: ModelTuningProfile; failure?: LoadFailure } | null>(null);
  const [reloading, setReloading] = useState(false);
  const [loadFailure, setLoadFailure] = useState<LoadFailure | null>(null);

  useEffect(() => {
    if (!modelPath) return;
    const tried = attempt.current?.sheet === modelPath ? attempt.current : null;
    setActivePath(tried?.path ?? modelPath);
    setStatusMsg(null);
    setLoadFailure(tried?.failure ?? null);
    setAdvancedOpen(false);
    if (isCloudModelPath(modelPath)) return;
    invoke<LocalModelFile[]>("scan_local_models")
      .then(setModels)
      .catch(() => {});
    invoke<HardwareProfile>("detect_hardware")
      .then(setHw)
      .catch(() => {});
  }, [modelPath]);

  useEffect(() => {
    if (!modelPath || !activePath) return;
    let current = true;
    setLoadedProfilePath("");
    invoke<ModelTuningProfile>("get_model_profile", { modelPath: activePath })
      .then((loaded) => {
        if (!current) return;
        const tried = attempt.current?.path === activePath ? attempt.current : null;
        if (tried?.failure) attempt.current = null;
        setProfile({ ...DEFAULT_PROFILE, ...loaded, ...tried?.profile });
        setLoadedProfilePath(activePath);
      })
      .catch((err) => {
        if (current) setStatusMsg(`Error: ${String(err)}`);
      });
    return () => { current = false; };
  }, [modelPath, activePath]);

  const currentModelInfo = models.find((m) => m.path === activePath);
  const modelMeta = useMemo(
    () =>
      activePath
        ? parseGgufMetadata(
            activePath,
            currentModelInfo ? currentModelInfo.size_mb * 1024 * 1024 : undefined,
            currentModelInfo?.architecture,
            currentModelInfo?.is_projector
          )
        : null,
    [activePath, currentModelInfo]
  );

  const mmprojFiles = useMemo(
    () => models.filter((m) => isLocalProjector(m) && !isSpeechModel(m.path)),
    [models]
  );
  const mainModels = useMemo(
    () => models.filter((m) => !isAuxiliaryModel(m)),
    [models]
  );
  const projectorGroups = useMemo(() => {
    const parent = (path: string) => path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
    const folder = parent(activePath);
    return {
      nearby: mmprojFiles.filter((m) => parent(m.path) === folder),
      other: mmprojFiles.filter((m) => parent(m.path) !== folder),
    };
  }, [activePath, mmprojFiles]);

  const estimateKey = JSON.stringify([activePath, profile.cacheTypeK, profile.cacheTypeV]);
  useEffect(() => {
    if (!modelPath || !activePath || loadedProfilePath !== activePath || isCloudModelPath(activePath)) return;
    let current = true;
    const timer = window.setTimeout(() => {
      invoke<ModelMemoryEstimate>("estimate_model_memory", {
        modelPath: activePath, cacheTypeK: profile.cacheTypeK, cacheTypeV: profile.cacheTypeV,
      }).then((value) => {
        if (current) setMemoryResult({ key: estimateKey, value });
      }).catch(() => {
        if (current) setMemoryResult(null);
      });
    }, 150);
    return () => { current = false; window.clearTimeout(timer); };
  }, [modelPath, activePath, loadedProfilePath, profile.cacheTypeK, profile.cacheTypeV, estimateKey]);

  useEffect(() => {
    setRuntimeMemory(null);
    if (!modelPath || !activePath || isCloudModelPath(activePath)) return;
    let stopped = false;
    let pending = false;
    const refresh = async () => {
      if (stopped || pending) return;
      pending = true;
      try {
        const sample = await invoke<RuntimeMemorySample | null>("runtime_memory_sample");
        if (!stopped) setRuntimeMemory(sample?.modelPath === activePath ? sample : null);
      } catch {
        if (!stopped) setRuntimeMemory(null);
      } finally {
        pending = false;
      }
    };
    void refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => { stopped = true; window.clearInterval(timer); };
  }, [modelPath, activePath]);

  const memory = memoryResult?.key === estimateKey ? memoryResult.value : null;

  const patch = (next: Partial<ModelTuningProfile>) => {
    setProfile((prev) => {
      const merged = { ...prev, ...next };
      if (merged.cacheTypeV !== "f16") {
        merged.flashAttn = true;
      }
      return merged;
    });
  };

  const maxModelCtx =
    profile.contextSize > 0
      ? profile.contextSize
      : memory?.autoContextSize ?? (profile.autoContextSize || 32768);
  const agentParallelism = profile.agentParallelism ?? 0;
  const agentContext = Math.floor(maxModelCtx / Math.max(agentParallelism, 1));
  const profileReady = loadedProfilePath === activePath && !!activePath;

  const compactTokens =
    (profile.compactAtTokens ?? 0) > 0
      ? Math.min(maxModelCtx, profile.compactAtTokens ?? 0)
      : Math.round(maxModelCtx * 0.75);
  const compactPct = Math.min(100, Math.round((compactTokens / maxModelCtx) * 100));

  const totalRamGb = hw && hw.total_ram_mb > 0 ? hw.total_ram_mb / 1024 : null;
  const hostKvBudget = memory?.hostKvContextBudget;
  const hostContextEstimate = hostKvBudget != null
    ? Math.min(hostKvBudget, memory?.contextLimit ?? hostKvBudget) : null;
  const weightsGb = memory?.weightBytes != null ? memory.weightBytes / 1073741824
    : currentModelInfo ? currentModelInfo.size_mb / 1024 : null;
  const estimatedKvGb = memory?.kvBytesPerToken != null
    ? memory.kvBytesPerToken * maxModelCtx / 1073741824 : null;
  const hybridAttentionKvGb = memory?.hybridAttentionKvBytesPerToken != null
    ? memory.hybridAttentionKvBytesPerToken * maxModelCtx / 1073741824 : null;
  const recurrentReservedGb = memory?.recurrentReservedBytes != null
    ? memory.recurrentReservedBytes / 1073741824 : null;
  const approxKvGb = memory?.approxKvBytesPerToken != null
    ? (memory.approxKvBytesPerToken * maxModelCtx + (memory.approxRecurrentReservedBytes ?? 0)) / 1073741824 : null;
  const estimatedCacheGb = estimatedKvGb ?? (hybridAttentionKvGb != null && recurrentReservedGb != null
    ? hybridAttentionKvGb + recurrentReservedGb : null) ?? approxKvGb;
  const weightsPct = totalRamGb && weightsGb != null ? Math.min(100, weightsGb / totalRamGb * 100) : 0;
  const kvPct = totalRamGb && estimatedCacheGb != null ? Math.min(100 - weightsPct, estimatedCacheGb / totalRamGb * 100) : 0;
  // The meter under the context slider replaces the plain bar whenever the cache can be sized at all.
  const hasContextMeter = profileReady && weightsGb != null &&
    (memory?.kvBytesPerToken ?? memory?.hybridAttentionKvBytesPerToken ?? memory?.approxKvBytesPerToken) != null;
  const vForcedFa = profile.cacheTypeV !== "f16";

  const handleSave = async (reload: boolean) => {
    if (!profileReady) return;
    setSaving(true);
    setLoadFailure(null);
    setStatusMsg(null);
    const sheet = modelPath ?? activePath;
    const sheetOpen = () => useGraphStore.getState().tuningModalModelPath === sheet;
    if (reload) {
      attempt.current = { sheet, path: activePath, profile };
      setReloading(true);
    }
    try {
      if (reload) {
        await invoke("reload_model_with_profile", {
          backend: selectedBackend,
          modelPath: activePath,
          profile,
        });
      } else {
        await invoke("save_model_tuning_profile", {
          modelPath: activePath,
          profile,
        });
      }
      const updated = await invoke<ModelTuningProfile>("get_model_profile", {
        modelPath: activePath,
      });
      if (reload) {
        attempt.current = null;
        if (sheetOpen()) openTuningModal(null);
      } else {
        setProfile({ ...DEFAULT_PROFILE, ...updated });
      }
      window.dispatchEvent(
        new CustomEvent("loors:model-profile-updated", {
          detail: { modelPath: activePath, profile: updated },
        })
      );
      if (!reload) setStatusMsg(L("Profile saved."));
    } catch (err) {
      if (reload) {
        const failure = explainLoadFailure(err);
        if (sheetOpen()) {
          attempt.current = null;
          setLoadFailure(failure);
        } else {
          attempt.current = { sheet, path: activePath, profile, failure };
          openTuningModal(sheet);
        }
      } else {
        setStatusMsg(`Error: ${String(err)}`);
      }
    } finally {
      setSaving(false);
      setReloading(false);
    }
  };

  const handleDeleteModel = async () => {
    if (!activePath) return;
    const shortName = activePath.split(/[\\/]/).pop() ?? activePath;
    if (!window.confirm(L("Permanently delete \"{shortName}\" from disk?", { shortName }))) {
      return;
    }
    setSaving(true);
    try {
      await invoke("delete_local_model", { path: activePath });
      if (activeModelPath === activePath) {
        setActiveModelPath("");
      }
      window.dispatchEvent(new CustomEvent("loors:models-changed"));
      openTuningModal(null);
    } catch (err) {
      setStatusMsg(`Error: ${String(err)}`);
    } finally {
      setSaving(false);
    }
  };
  return {
    locale,
    L,
    modelPath,
    openTuningModal,
    activePath,
    setActivePath,
    profile,
    runtimeMemory,
    advancedOpen,
    setAdvancedOpen,
    saving,
    statusMsg,
    reloading,
    loadFailure,
    modelMeta,
    mmprojFiles,
    mainModels,
    projectorGroups,
    memory,
    patch,
    maxModelCtx,
    agentParallelism,
    agentContext,
    profileReady,
    compactTokens,
    compactPct,
    hostContextEstimate,
    totalRamGb,
    // On shared-memory chips (Strix Halo, Apple) the dedicated VRAM is a tiny carve-out; what the GPU
    // can really use is the GTT pool, so that is the free GPU memory worth showing.
    freeVramGb: hw?.shared_memory_likely
      ? (hw.largest_free_gtt_mb != null ? hw.largest_free_gtt_mb / 1024 : null)
      : (hw?.largest_free_vram_mb ? hw.largest_free_vram_mb / 1024 : null),
    sharedGpuMemory: hw?.shared_memory_likely ?? false,
    weightsGb,
    estimatedKvGb,
    hasContextMeter,
    approxKvGb,
    hybridAttentionKvGb,
    recurrentReservedGb,
    weightsPct,
    kvPct,
    vForcedFa,
    handleSave,
    handleDeleteModel,
  };
}

export type ModelTuningState = ReturnType<typeof useModelTuningState>;
