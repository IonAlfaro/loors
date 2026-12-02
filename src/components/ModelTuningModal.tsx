import { ModalBackdrop } from "./ModalBackdrop";
import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight, Trash2, X } from "lucide-react";
import { useI18n } from "../i18n";
import { invoke } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import {
  isCloudModelPath,
  parseGgufMetadata,
  type HardwareProfile,
  type LocalModelFile,
  type ModelTuningProfile,
} from "../types/graph";

const DEFAULT_PROFILE: ModelTuningProfile = {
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
  maxTokens: 6144,
  seed: -1,
  mmprojPath: "",
};

const KV_TYPES = ["f16", "q8_0", "q5_0", "q4_0", "iq4_nl"];

interface WindowsGpuMemory {
  adapterId: string;
  dedicatedBytes: number | null;
  sharedBytes: number | null;
}

interface RuntimeMemorySample {
  modelPath: string;
  pid: number;
  residentBytes: number;
  virtualBytes: number;
  macosPhysicalFootprintBytes?: number | null;
  amdGpuMemory?: { vramBytes: number | null; gttBytes: number | null } | null;
  nvidiaGpuMemory?: { gpuUuid: string; usedBytes: number | null }[];
  windowsGpuMemory?: WindowsGpuMemory[];
  contextSize: number;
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

interface ModelMemoryEstimate {
  weightBytes: number | null;
  kvBytesPerToken: number | null;
  hybridAttentionKvBytesPerToken?: number | null;
  recurrentBytesPerSequence?: number | null;
  recurrentSequenceReserve?: number | null;
  recurrentReservedBytes?: number | null;
  contextLimit: number | null;
  hostKvContextBudget?: number | null;
  autoContextSize: number;
}


export function ModelTuningModal() {
  const { locale } = useI18n();
  const L = (en: string, es: string) => locale === "es" ? es : en;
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

  useEffect(() => {
    if (!modelPath) return;
    setActivePath(modelPath);
    setStatusMsg(null);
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
        setProfile({ ...DEFAULT_PROFILE, ...loaded });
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
    () => models.filter((m) => parseGgufMetadata(m.path, undefined, m.architecture, m.is_projector).isMmproj),
    [models]
  );
  const mainModels = useMemo(
    () => models.filter((m) => !parseGgufMetadata(m.path, undefined, m.architecture, m.is_projector).isMmproj),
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
  if (!modelPath) return null;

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
  const estimatedCacheGb = estimatedKvGb ?? (hybridAttentionKvGb != null && recurrentReservedGb != null
    ? hybridAttentionKvGb + recurrentReservedGb : null);
  const weightsPct = totalRamGb && weightsGb != null ? Math.min(100, weightsGb / totalRamGb * 100) : 0;
  const kvPct = totalRamGb && estimatedCacheGb != null ? Math.min(100 - weightsPct, estimatedCacheGb / totalRamGb * 100) : 0;
  const vForcedFa = profile.cacheTypeV !== "f16";

  const handleSave = async (reload: boolean) => {
    if (!profileReady) return;
    setSaving(true);
    setStatusMsg(reload ? L("Reloading the model in llama.cpp…", "Recargando modelo en llama.cpp…") : null);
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
      setProfile({ ...DEFAULT_PROFILE, ...updated });
      window.dispatchEvent(
        new CustomEvent("loors:model-profile-updated", {
          detail: { modelPath: activePath, profile: updated },
        })
      );
      if (reload) {
        openTuningModal(null);
      } else {
        setStatusMsg(L("Profile saved.", "Perfil guardado."));
      }
    } catch (err) {
      setStatusMsg(`Error: ${String(err)}`);
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteModel = async () => {
    if (!activePath) return;
    const shortName = activePath.split(/[\\/]/).pop() ?? activePath;
    if (!window.confirm(L(`Permanently delete "${shortName}" from disk?`, `¿Eliminar permanentemente "${shortName}" del disco?`))) {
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

  if (isCloudModelPath(modelPath)) {
    const defaultContext = profile.autoContextSize ? profile.autoContextSize.toLocaleString(locale) : null;
    return (
      <ModalBackdrop label={L("Agent context", "Contexto del agente")} onClose={() => openTuningModal(null)}>
        <div className="sheet-modal">
          <div className="sheet-header">
            <div className="sheet-title-col">
              <h3>{L("Agent context", "Contexto del agente")}</h3>
              <span className="sheet-subtitle truncate-text">{modelPath}</span>
            </div>
            <button type="button" className="icon-btn" aria-label={L("Close", "Cerrar")} onClick={() => openTuningModal(null)}>
              <X size={16} />
            </button>
          </div>
          <form onSubmit={(event) => {
            event.preventDefault();
            void handleSave(false);
          }}>
            <div className="sheet-body">
              <div className="sheet-row-stack">
                <label className="sheet-label" htmlFor="local-api-context">{L("Context budget (tokens)", "Presupuesto de contexto (tokens)")}</label>
                <input
                  className="sheet-control"
                  id="local-api-context"
                  type="number"
                  min={0}
                  max={4294967295}
                  step={1}
                  value={profileReady ? profile.contextSize : ""}
                  disabled={!profileReady || saving}
                  onChange={(event) => patch({ contextSize: Number(event.target.value) })}
                />
                {profileReady && defaultContext && <p className="context-hint">
                  {L(
                    `Use 0 for the default of ${defaultContext} tokens. Match this budget to the active server context. This setting controls requests from the agent.`,
                    `Usa 0 para aplicar el valor predeterminado de ${defaultContext} tokens. Ajusta el presupuesto a la ventana activa del servidor. Este ajuste controla las peticiones del agente.`,
                  )}
                </p>}
              </div>
              {profileReady && !defaultContext && <p className="context-hint">{L("Use 0 if the model context window is unknown.", "Usa 0 si desconoces la ventana del modelo.")}</p>}
              {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
            </div>
            <div className="sheet-footer">
              <div className="sheet-footer-actions">
                <button type="submit" className="btn-primary" disabled={saving || !profileReady}>
                  {L("Save profile", "Guardar")}
                </button>
              </div>
            </div>
          </form>
        </div>
      </ModalBackdrop>
    );
  }

  return (
    <ModalBackdrop label={L("Model options", "Opciones del modelo")} onClose={() => openTuningModal(null)}>
      <div className="sheet-modal" onClick={(e) => e.stopPropagation()}>
        <div className="sheet-header">
          <div className="sheet-title-col">
            <h3>{L("Model options", "Opciones del modelo")}</h3>
            <span className="sheet-subtitle truncate-text">
              {modelMeta
                ? `${modelMeta.baseName} · ${modelMeta.quant}${
                    modelMeta.sizeGb > 0 ? ` · ${modelMeta.sizeGb.toFixed(1)} GB` : ""
                  }`
                : activePath}
            </span>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label={L("Close", "Cerrar")}
            onClick={() => openTuningModal(null)}
          >
            <X size={16} />
          </button>
        </div>

        <div className="sheet-body">
          {/* Model Switcher if multiple */}
          {mainModels.length > 1 && (
            <div className="sheet-row">
              <label className="sheet-label" htmlFor="tuning-model">{L("Model", "Modelo")}</label>
              <select
                id="tuning-model"
                className="sheet-control"
                value={activePath}
                disabled={saving}
                onChange={(e) => setActivePath(e.target.value)}
              >
                {mainModels.map((m) => (
                  <option key={m.path} value={m.path}>
                    {m.name} ({(m.size_mb / 1024).toFixed(1)} GB)
                  </option>
                ))}
              </select>
            </div>
          )}

          {/* Slim Memory Estimate */}
          <div className="sheet-mem">
            <div className="sheet-mem-head tabular-nums">
              <span>{L("Estimated memory", "Memoria estimada")}</span>
              <span>
                {weightsGb == null ? "—" : `${weightsGb.toFixed(2)} GiB ${L("weights", "pesos")}`} ·{" "}
                {estimatedKvGb != null ? `${estimatedKvGb.toFixed(2)} GiB KV`
                  : hybridAttentionKvGb != null ? `${hybridAttentionKvGb.toFixed(2)} GiB ${L("attention KV only", "solo KV de atención")}`
                  : L("KV unknown", "KV sin estimación")}
              </span>
            </div>
            <div className="vram-bar-track">
              <div className="vram-seg-weights" style={{ width: `${weightsPct}%` }} />
              <div className="vram-seg-kv" style={{ width: `${kvPct}%` }} />
            </div>
            <p className="context-hint">{L("Estimated storage only, compared with total system RAM. Excludes runtime buffers and GPU allocation limits.", "Solo almacenamiento estimado, comparado con la RAM total. No incluye buffers de ejecución ni límites de asignación GPU.")}</p>
            {runtimeMemory?.modelPath === activePath && (
              <p className="context-hint">
                <strong>{L("Observed llama.cpp memory", "Memoria observada de llama.cpp")}: {(runtimeMemory.residentBytes / 1073741824).toFixed(2)} GiB</strong>
                {" · "}{L("PID", "PID")} {runtimeMemory.pid}
                {" · "}{L("Loaded context", "Contexto cargado")}: {runtimeMemory.contextSize.toLocaleString()}
                {" · "}{L("Virtual address space", "Espacio virtual")}: {(runtimeMemory.virtualBytes / 1073741824).toFixed(2)} GiB.
                {" "}{L("Resident process memory, sampled periodically (5 seconds between probes); not dedicated GPU memory or total system usage.", "Memoria residente del proceso, medida periódicamente (5 segundos entre consultas); no equivale a VRAM dedicada ni al consumo total del sistema.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.macosPhysicalFootprintBytes != null && (
              <p className="context-hint">
                <strong>{L("macOS physical footprint", "Huella física de macOS")}: {(runtimeMemory.macosPhysicalFootprintBytes / 1073741824).toFixed(2)} GiB.</strong>
                {" "}{L("Memory charged to the runtime by macOS, not a separate Metal-only counter. Do not add to resident memory.", "Memoria atribuida al runtime por macOS, no un contador exclusivo de Metal. No se suma a la memoria residente.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.prefillTotals != null && runtimeMemory.prefillTotals.milliseconds > 0 && (
              <p className="context-hint">
                <strong>{L("Session prompt evaluation throughput", "Velocidad de procesamiento del prompt en la sesión")}:</strong>{" "}
                {(1000 * runtimeMemory.prefillTotals.tokens / runtimeMemory.prefillTotals.milliseconds).toFixed(2)} t/s.
                {" "}{L("Measured generations", "Generaciones medidas")}: {runtimeMemory.prefillTotals.measuredGenerations.toLocaleString()}.
                {" "}{L("Uses evaluated tokens reported by the runtime, not total conversation length.", "Utiliza los tokens evaluados comunicados por el runtime, no la longitud total de la conversación.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.generationTotals != null && runtimeMemory.generationTotals.milliseconds > 0 && (
              <p className="context-hint">
                <strong>{L("Session generation throughput", "Velocidad de generación de la sesión")}:</strong>{" "}
                {(1000 * runtimeMemory.generationTotals.tokens / runtimeMemory.generationTotals.milliseconds).toFixed(2)} t/s.
                {" "}{L("Measured generations", "Generaciones medidas")}: {runtimeMemory.generationTotals.measuredGenerations.toLocaleString()}.
                {" "}{L("Excludes prompt processing and request overhead.", "Excluye el procesamiento del prompt y la sobrecarga de la petición.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled != null && (
              <p className="context-hint">
                <strong>MTP:</strong>{" "}
                {runtimeMemory.mtpEnabled ? L("Enabled at startup", "Habilitado al arrancar") : L("Not enabled", "No habilitado")}.
                {" "}{L("Startup configuration, not measured speculative acceptance.", "Configuración de arranque, no una medición de aceptación especulativa.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true && (
              <p className="context-hint">
                <strong>{L("Last completed generation — speculative acceptance", "Última generación completada — aceptación especulativa")}:</strong>{" "}
                {runtimeMemory.lastSpeculative == null
                  ? L("Not reported", "Sin datos comunicados")
                  : runtimeMemory.lastSpeculative.drafted === 0
                    ? L("No draft tokens proposed", "Sin tokens especulativos propuestos")
                    : `${(100 * runtimeMemory.lastSpeculative.accepted / runtimeMemory.lastSpeculative.drafted).toFixed(1)}% (${runtimeMemory.lastSpeculative.accepted.toLocaleString()} / ${runtimeMemory.lastSpeculative.drafted.toLocaleString()})`}.
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true && runtimeMemory.speculativeTotals != null && runtimeMemory.speculativeTotals.measuredGenerations > 0 && (
              <p className="context-hint">
                <strong>{L("Session speculative acceptance", "Aceptación especulativa de la sesión")}:</strong>{" "}
                {runtimeMemory.speculativeTotals.drafted > 0
                  ? `${(100 * runtimeMemory.speculativeTotals.accepted / runtimeMemory.speculativeTotals.drafted).toFixed(1)}% (${runtimeMemory.speculativeTotals.accepted.toLocaleString()} / ${runtimeMemory.speculativeTotals.drafted.toLocaleString()})`
                  : L("No draft tokens proposed", "Sin tokens especulativos propuestos")}.
                {" "}{L("Measured generations", "Generaciones medidas")}: {runtimeMemory.speculativeTotals.measuredGenerations.toLocaleString()}.
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true &&
              runtimeMemory.mtpObservations != null &&
              runtimeMemory.mtpObservations.generation.measuredGenerations > 0 &&
              runtimeMemory.mtpObservations.generation.milliseconds > 0 &&
              runtimeMemory.mtpObservations.speculation.drafted > 0 && (
              <p className="context-hint">
                <strong>{L("Paired MTP measurements", "Mediciones MTP correlacionadas")}:</strong>{" "}
                {(1000 * runtimeMemory.mtpObservations.generation.tokens / runtimeMemory.mtpObservations.generation.milliseconds).toFixed(1)} tok/s
                {" · "}{(100 * runtimeMemory.mtpObservations.speculation.accepted / runtimeMemory.mtpObservations.speculation.drafted).toFixed(1)}%
                {" · "}{runtimeMemory.mtpObservations.generation.measuredGenerations.toLocaleString()} {L("generations", "generaciones")}.
                {" "}{L("Same timing samples; not a comparison against MTP disabled.", "Mismas muestras temporales; no es una comparación con MTP desactivado.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.moeOffloadMode != null && runtimeMemory.moeOffloadMode !== "none" && (
              <p className="context-hint">
                <strong>{L("Requested MoE CPU placement", "Distribución MoE solicitada en CPU")}:</strong>{" "}
                {runtimeMemory.moeOffloadMode === "small_partial" ? L("Small partial offload", "Traslado parcial reducido")
                  : runtimeMemory.moeOffloadMode === "partial" ? L("Partial offload", "Traslado parcial")
                  : runtimeMemory.moeOffloadMode === "dynamic_partial" ? L("Dynamic partial offload", "Traslado parcial dinámico")
                  : runtimeMemory.moeOffloadMode === "full" ? L("Full expert offload", "Traslado completo de expertos")
                  : L("Unknown", "Desconocido")}.
                {typeof runtimeMemory.moeRequestedCpuLayers === "number" && Number.isSafeInteger(runtimeMemory.moeRequestedCpuLayers) && runtimeMemory.moeRequestedCpuLayers > 0 && (
                  <> {L("Requested CPU expert layers", "Capas de expertos solicitadas en CPU")}: {runtimeMemory.moeRequestedCpuLayers.toLocaleString()}.</>
                )}
                {typeof runtimeMemory.moeRequestedExpertWeightBytes === "number" && Number.isSafeInteger(runtimeMemory.moeRequestedExpertWeightBytes) && runtimeMemory.moeRequestedExpertWeightBytes > 0 && (
                  <> {L("Routed expert weight storage requested on CPU (not measured RAM or freed VRAM)", "Almacenamiento de pesos de expertos solicitado en CPU (no equivale a RAM medida ni VRAM liberada)")}: {(runtimeMemory.moeRequestedExpertWeightBytes / (1024 ** 3)).toLocaleString(undefined, { maximumFractionDigits: 3 })} GiB.</>
                )}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.memoryRetryUsed && (
              <p className="context-hint">
                {L("Runtime memory placement has changed. Effective microbatch: ", "La distribución de memoria del runtime ha cambiado. Microbatch efectivo: ")}
                {runtimeMemory.effectiveUbatchSize?.toLocaleString()}.
                {" "}{L("Your saved tuning profile is unchanged.", "Tu perfil de configuración guardado no se ha modificado.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.amdGpuMemory && (
              <p className="context-hint">
                <strong>AMDGPU (DRM):</strong>
                {" "}VRAM: {runtimeMemory.amdGpuMemory.vramBytes == null ? "—" : `${(runtimeMemory.amdGpuMemory.vramBytes / 1073741824).toFixed(2)} GiB`}
                {" · "}GTT: {runtimeMemory.amdGpuMemory.gttBytes == null ? "—" : `${(runtimeMemory.amdGpuMemory.gttBytes / 1073741824).toFixed(2)} GiB`}.
                {" "}{L("Observed resident memory attributed to DRM clients; shared buffers may overlap. Do not add to process RAM.", "Memoria residente observada por cliente DRM; los buffers compartidos pueden solaparse. No se suma a la RAM del proceso.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && (runtimeMemory.nvidiaGpuMemory?.length ?? 0) > 0 && (
              <div className="context-hint">
                <strong>NVIDIA (nvidia-smi)</strong>
                {runtimeMemory.nvidiaGpuMemory?.map((gpu) => (
                  <div key={gpu.gpuUuid} title={gpu.gpuUuid}>
                    {gpu.gpuUuid.slice(0, 20)}…: {gpu.usedBytes == null
                      ? L("Unavailable", "No disponible")
                      : `${(gpu.usedBytes / 1073741824).toFixed(2)} GiB`}
                  </div>
                ))}
                {L("Compute-process memory reported by the driver. Windows WDDM and other configurations may not expose it.", "Memoria del proceso de cómputo comunicada por el controlador. Windows WDDM y otras configuraciones pueden no exponerla.")}
              </div>
            )}
            {runtimeMemory?.modelPath === activePath && (runtimeMemory.windowsGpuMemory?.length ?? 0) > 0 && (
              <div className="context-hint">
                <strong>{L("Windows GPU process counters", "Contadores GPU por proceso de Windows")}</strong>
                {runtimeMemory.windowsGpuMemory?.map((gpu) => (
                  <div key={gpu.adapterId}>
                    {gpu.adapterId}: {L("Dedicated", "Dedicada")} {gpu.dedicatedBytes == null ? "—" : `${(gpu.dedicatedBytes / 1073741824).toFixed(2)} GiB`}
                    {" · "}{L("Shared", "Compartida")} {gpu.sharedBytes == null ? "—" : `${(gpu.sharedBytes / 1073741824).toFixed(2)} GiB`}
                  </div>
                ))}
                {L("OS counters may overlap NVIDIA measurements and resident process memory. Do not add them.", "Los contadores del sistema pueden solaparse con las mediciones de NVIDIA y la memoria residente. No se suman.")}
              </div>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.peaks && (
              <div className="context-hint">
                <strong>{L("Observed peaks since runtime startup", "Picos observados desde el inicio del runtime")}</strong>
                <div>{L("Resident memory", "Memoria residente")}: {(runtimeMemory.peaks.residentBytes / 1073741824).toFixed(2)} GiB
                  {" · "}{L("Virtual address space", "Espacio virtual")}: {(runtimeMemory.peaks.virtualBytes / 1073741824).toFixed(2)} GiB</div>
                {runtimeMemory.peaks.macosPhysicalFootprintBytes != null && <div>{L("macOS physical footprint", "Huella física de macOS")}: {(runtimeMemory.peaks.macosPhysicalFootprintBytes / 1073741824).toFixed(2)} GiB</div>}
                {runtimeMemory.peaks.amdVramBytes != null && <div>AMD VRAM: {(runtimeMemory.peaks.amdVramBytes / 1073741824).toFixed(2)} GiB</div>}
                {runtimeMemory.peaks.amdGttBytes != null && <div>AMD GTT: {(runtimeMemory.peaks.amdGttBytes / 1073741824).toFixed(2)} GiB</div>}
                {Object.entries(runtimeMemory.peaks.nvidiaBytesByUuid).map(([uuid, bytes]) => (
                  <div key={uuid} title={uuid}>NVIDIA {uuid.slice(0, 20)}…: {(bytes / 1073741824).toFixed(2)} GiB</div>
                ))}
                {Object.values(runtimeMemory.peaks.windowsGpuByAdapter ?? {}).map((gpu) => (
                  <div key={gpu.adapterId}>Windows {gpu.adapterId}: {L("Dedicated", "Dedicada")} {gpu.dedicatedBytes == null ? "—" : `${(gpu.dedicatedBytes / 1073741824).toFixed(2)} GiB`}
                    {" · "}{L("Shared", "Compartida")} {gpu.sharedBytes == null ? "—" : `${(gpu.sharedBytes / 1073741824).toFixed(2)} GiB`}</div>
                ))}
                {runtimeMemory.peaks.sampleCount.toLocaleString()} {L("samples. Independent maxima, not simultaneous or additive. Short spikes may be missed.", "muestras. Máximos independientes, no simultáneos ni sumables. Pueden omitirse picos breves.")}
              </div>
            )}
            {hybridAttentionKvGb != null && (
              <p className="context-hint">{recurrentReservedGb != null
                ? L("Hybrid model: the memory bar and context estimate include attention KV and reserved base recurrent state.", "Modelo híbrido: la barra y la estimación de contexto incluyen KV de atención y la reserva del estado recurrente base.")
                : L("Hybrid model: only full-attention KV is estimated. Recurrent state is unknown, so the combined cache estimate is unavailable.", "Modelo híbrido: solo se estima la KV de atención completa. Se desconoce el estado recurrente, por lo que no hay estimación conjunta de caché.")}</p>
            )}
            {memory?.recurrentBytesPerSequence != null && (
              <p className="context-hint">
                {L("Base recurrent state (F32) per sequence: ", "Estado recurrente base (F32) por secuencia: ")}
                {(memory.recurrentBytesPerSequence / 1048576).toFixed(1)} MiB.
                {memory.recurrentSequenceReserve != null && recurrentReservedGb != null && (
                  <>{" "}{L("Reserved for", "Reserva para")} {memory.recurrentSequenceReserve} {L("sequences", "secuencias")}: {(recurrentReservedGb * 1024).toFixed(1)} MiB.</>
                )}
                {" "}{L("Actual runtime slots and rollback snapshots may increase consumption.", "Las secuencias reales del runtime y las copias para restauración pueden aumentar el consumo.")}
              </p>
            )}
            {hostContextEstimate != null && (
              <p className="context-hint">
                {hostContextEstimate === 0
                  ? L("No room for the minimum KV context in the conservative host RAM budget.", "Sin margen para el contexto KV mínimo en el presupuesto conservador de RAM.")
                  : L("Estimated host RAM context ceiling: ", "Techo estimado de contexto en RAM: ") + hostContextEstimate.toLocaleString(locale) + " " + L("tokens", "tokens")}
                {" "}{L("Not a GPU limit or a guarantee of successful allocation.", "No es un límite de GPU ni garantiza la asignación.")}
              </p>
            )}
            {hostContextEstimate != null && maxModelCtx > hostContextEstimate && (
              <p className="context-hint" role="status">{L("Selected context exceeds the conservative host memory estimate; GPU offload or reducing context may be necessary.", "El contexto seleccionado supera la estimación conservadora de RAM; puede ser necesario utilizar la GPU o reducir el contexto.")}</p>
            )}
            {memory?.contextLimit != null && maxModelCtx > memory.contextLimit && (
              <p className="context-hint">{L("Selected context exceeds the model metadata limit.", "El contexto seleccionado supera el límite declarado por el modelo.")}</p>
            )}
          </div>

          <div className="sheet-divider" />

          <div className="context-card context-tuning-card">
            <div className="sheet-row-stack">
              <div className="sheet-row-top">
                <label className="sheet-label" htmlFor="model-context-size">{L("Context window", "Ventana de contexto")}</label>
                <div className="sheet-inline-val">
                  <button
                    type="button"
                    className={`sheet-pill-toggle ${profile.contextSize === 0 ? "active" : ""}`}
                    aria-pressed={profile.contextSize === 0}
                    disabled={!profileReady || saving}
                    onClick={() => patch({ contextSize: profile.contextSize === 0 ? maxModelCtx : 0 })}
                  >
                    Auto
                  </button>
                  <span className="sheet-readout tabular-nums">
                    {profileReady ? `${maxModelCtx.toLocaleString(locale)} tokens` : "—"}
                  </span>
                </div>
              </div>
              <input
                type="range"
                id="model-context-size"
                className="clean-slider"
                min={Math.min(4096, maxModelCtx)}
                max={Math.max(262144, maxModelCtx)}
                step="1"
                value={maxModelCtx}
                disabled={!profileReady || saving}
                onChange={(e) => patch({ contextSize: Number(e.target.value) })}
              />
              <p className="context-hint">{L("Total llama.cpp capacity for input and output. Auto sets the size based on RAM.", "Capacidad total de entrada y respuesta de llama.cpp. Auto ajusta el tamaño según la RAM.")}</p>
            </div>

            <div className="sheet-row-stack">
              <div className="sheet-row-top">
                <label className="sheet-label" htmlFor="model-agent-parallelism">{L("Agent context allocation", "Reparto del contexto del agente")}</label>
                <select
                  id="model-agent-parallelism"
                  className="sheet-control"
                  value={agentParallelism}
                  disabled={!profileReady || saving}
                  onChange={(e) => patch({ agentParallelism: Number(e.target.value) })}
                >
                  <option value={0}>{L("Automatic", "Automático")}</option>
                  <option value={1}>{L("One at a time", "Una a la vez")}</option>
                  <option value={2}>{L("Two, fixed split", "Dos, reparto fijo")}</option>
                </select>
              </div>
              <p className="context-hint">
                {profileReady && <strong>{agentContext.toLocaleString(locale)} {L("tokens max. per request. ", "tokens como máximo por petición. ")}</strong>}
                {agentParallelism === 0
                  ? L(
                      "Requests share context and wait if space is busy. Older runtimes process one request at a time.",
                      "Las peticiones comparten el contexto y esperan si el espacio está ocupado. En versiones antiguas se atienden de una en una.",
                    )
                  : L(
                      "One request uses the full window. With a fixed split, each request gets half.",
                      "Una petición usa toda la ventana. Con el reparto fijo, cada petición dispone de la mitad.",
                    )}
              </p>
            </div>

            {/* Compaction Threshold Slider */}
            <div className="sheet-row-stack">
              <div className="sheet-row-top">
                <label className="sheet-label" htmlFor="model-compaction">{L("Compaction threshold", "Umbral de compactación")}</label>
                <div className="sheet-inline-val">
                  <button
                    type="button"
                    className={`sheet-pill-toggle ${(profile.compactAtTokens ?? 0) === 0 ? "active" : ""}`}
                    aria-pressed={!profile.compactAtTokens}
                    disabled={!profileReady || saving}
                    onClick={() =>
                      patch({
                        compactAtTokens:
                          (profile.compactAtTokens ?? 0) === 0 ? compactTokens : 0,
                      })
                    }
                  >
                    Auto · 75%
                  </button>
                  <span className="sheet-readout tabular-nums">
                    {profileReady ? `${compactTokens.toLocaleString(locale)} tokens · ${compactPct}%` : "—"}
                  </span>
                </div>
              </div>
              <input
                type="range"
                id="model-compaction"
                className="clean-slider"
                min="1"
                max={maxModelCtx}
                step="1"
                value={compactTokens}
                disabled={!profileReady || saving}
                onChange={(e) => patch({ compactAtTokens: Number(e.target.value) })}
              />
              <p className="context-hint">{L("When estimated usage exceeds this threshold, tool output is shortened to free space.", "Al superar este uso estimado, se acortan salidas de herramientas para liberar espacio.")}</p>
            </div>
          </div>

          {/* KV Cache K / V */}
          <div className="sheet-row">
            <span className="sheet-label">KV Cache K</span>
            <div className="seg-group">
              {KV_TYPES.map((k) => (
                <button
                  key={k}
                  type="button"
                  className={`seg-item ${profile.cacheTypeK === k ? "active" : ""}`}
                  onClick={() => patch({ cacheTypeK: k })}
                >
                  {k.toUpperCase()}
                </button>
              ))}
            </div>
          </div>

          <div className="sheet-row">
            <span className="sheet-label">KV Cache V</span>
            <div className="seg-group">
              {KV_TYPES.map((k) => (
                <button
                  key={k}
                  type="button"
                  className={`seg-item ${profile.cacheTypeV === k ? "active" : ""}`}
                  onClick={() => patch({ cacheTypeV: k })}
                >
                  {k.toUpperCase()}
                </button>
              ))}
            </div>
          </div>

          {/* Flash Attention */}
          <div className="sheet-row">
            <div>
              <span className="sheet-label">Flash Attention</span>
              {vForcedFa && (
                <span className="sheet-hint">{L("Required with quantized V cache", "Necesario con Cache V cuantizado")}</span>
              )}
            </div>
            <input
              type="checkbox"
              className="clean-checkbox"
              aria-label="Flash Attention"
              checked={profile.flashAttn}
              disabled={vForcedFa}
              onChange={(e) => patch({ flashAttn: e.target.checked })}
            />
          </div>

          {/* GPU Layers */}
          <div className="sheet-row-stack">
            <div className="sheet-row-top">
              <label className="sheet-label" htmlFor="model-gpu-layers">{L("GPU layers (-ngl)", "Capas en GPU (-ngl)")}</label>
              <div className="sheet-inline-val">
                <button type="button"
                  className={`sheet-pill-toggle ${profile.gpuLayers === -2 ? "active" : ""}`}
                  onClick={() => patch({ gpuLayers: -2 })}>
                  {L("Auto", "Auto")}
                </button>
                <button type="button"
                  className={`sheet-pill-toggle ${profile.gpuLayers === -1 ? "active" : ""}`}
                  onClick={() => patch({ gpuLayers: -1 })}>
                  {L("All", "Todas")}
                </button>
                <span className="sheet-readout tabular-nums">
                  {profile.gpuLayers === -2 ? "Auto" : profile.gpuLayers === -1 ? L("All", "Todas") : profile.gpuLayers}
                </span>
              </div>
            </div>
            <input
              type="range"
              id="model-gpu-layers"
              className="clean-slider"
              min="0"
              max="128"
              step="1"
              value={profile.gpuLayers < 0 ? 128 : profile.gpuLayers}
              onChange={(e) => patch({ gpuLayers: Number(e.target.value) })}
            />
            <p className="context-hint">{L("Auto uses llama.cpp memory fitting when supported. Older runtimes use the legacy GPU setting. Manual layer counts and explicit context are preserved.", "Auto utiliza el ajuste de memoria de llama.cpp cuando está disponible. Los runtimes antiguos usan el ajuste anterior. Se conservan las capas manuales y el contexto explícito.")}</p>
          </div>

          {/* Temperature */}
          <div className="sheet-row-stack">
            <div className="sheet-row-top">
              <label className="sheet-label" htmlFor="model-temperature">{L("Temperature", "Temperatura")}</label>
              <span className="sheet-readout tabular-nums">
                {profile.temperature.toFixed(2)}
              </span>
            </div>
            <input
              type="range"
              id="model-temperature"
              className="clean-slider"
              min="0"
              max="1.5"
              step="0.05"
              value={profile.temperature}
              onChange={(e) => patch({ temperature: Number(e.target.value) })}
            />
          </div>

          {/* Collapsible Advanced Section */}
          <button
            type="button"
            className="sheet-advanced-toggle"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
          >
            {advancedOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            <span>{L("Advanced parameters", "Parámetros avanzados")}</span>
          </button>

          {advancedOpen && (
            <div className="sheet-advanced-grid">
              <label className="sheet-field">
                <span>{L("Max output tokens", "Max tokens salida")}</span>
                <input
                  type="number"
                  step="512"
                  min="256"
                  value={profile.maxTokens}
                  onChange={(e) => patch({ maxTokens: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Top-P</span>
                <input
                  type="number"
                  step="0.02"
                  min="0"
                  max="1"
                  value={profile.topP}
                  onChange={(e) => patch({ topP: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Min-P</span>
                <input
                  type="number"
                  step="0.01"
                  min="0"
                  max="1"
                  value={profile.minP}
                  onChange={(e) => patch({ minP: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Repeat Penalty</span>
                <input
                  type="number"
                  step="0.02"
                  min="0.8"
                  max="2"
                  value={profile.repeatPenalty}
                  onChange={(e) => patch({ repeatPenalty: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Batch (-b)</span>
                <input
                  type="number"
                  step="128"
                  min="128"
                  value={profile.batchSize}
                  onChange={(e) => patch({ batchSize: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Micro-Batch (-ub)</span>
                <input
                  type="number"
                  step="64"
                  min="64"
                  value={profile.ubatchSize}
                  onChange={(e) => patch({ ubatchSize: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>{L("CPU threads (-t)", "Hilos CPU (-t)")}</span>
                <input
                  type="number"
                  min="0"
                  value={profile.threads}
                  onChange={(e) => patch({ threads: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>{L("Seed (-1 = random)", "Semilla (-1 = azar)")}</span>
                <input
                  type="number"
                  step="1"
                  value={profile.seed}
                  onChange={(e) => patch({ seed: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field sheet-span-2">
                <span>{L("Vision projector (mmproj)", "Proyector Visión (mmproj)")}</span>
                <select
                  value={profile.mmprojPath}
                  onChange={(e) => patch({ mmprojPath: e.target.value })}
                >
                  <option value="">{L("None", "Ninguno")}</option>
                  {profile.mmprojPath && !mmprojFiles.some((m) => m.path === profile.mmprojPath) && (
                    <option value={profile.mmprojPath}>{L("Saved projector (not discovered)", "Proyector guardado (no encontrado)")}: {profile.mmprojPath}</option>
                  )}
                  {projectorGroups.nearby.length > 0 && (
                    <optgroup label={L("Same folder — candidates", "Misma carpeta — candidatos")}>
                      {projectorGroups.nearby.map((m) => <option key={m.path} value={m.path}>{m.name} ({m.size_mb} MB)</option>)}
                    </optgroup>
                  )}
                  {projectorGroups.other.length > 0 && (
                    <optgroup label={L("Other folders — verify compatibility", "Otras carpetas — verifica compatibilidad")}>
                      {projectorGroups.other.map((m) => <option key={m.path} value={m.path}>{m.name} ({m.size_mb} MB) — {m.path}</option>)}
                    </optgroup>
                  )}
                </select>
              </label>
              <label className="sheet-field sheet-span-2">
                <span>{L("Additional CLI flags", "Flags CLI adicionales")}</span>
                <input
                  type="text"
                  placeholder="--rope-scaling linear"
                  value={profile.extraArgs}
                  onChange={(e) => patch({ extraArgs: e.target.value })}
                />
                <small>{L("Only RoPE and YaRN tuning flags are accepted here. Use the dedicated controls for runtime options.", "Aquí solo se admiten ajustes RoPE y YaRN. Usa los controles específicos para las opciones del runtime.")}</small>
              </label>
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={profile.mlock}
                  onChange={(e) => patch({ mlock: e.target.checked })}
                />
                <span>{L("Lock in RAM (--mlock)", "Bloquear en RAM (--mlock)")}</span>
              </label>
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={profile.noMmap}
                  onChange={(e) => patch({ noMmap: e.target.checked })}
                />
                <span>{L("Disable mmap (--no-mmap)", "Desactivar mmap (--no-mmap)")}</span>
              </label>
            </div>
          )}

              {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
        </div>

        <div className="sheet-footer">
          <button
            type="button"
            className="btn-ghost-danger"
            disabled={saving || !activePath}
            onClick={() => void handleDeleteModel()}
          >
            <Trash2 size={13} />
            <span>{L("Delete model", "Eliminar modelo")}</span>
          </button>

          <div className="sheet-footer-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => openTuningModal(null)}
            >
              {L("Close", "Cerrar")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={saving || !profileReady}
              onClick={() => void handleSave(false)}
            >
              {L("Save profile", "Guardar")}
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={saving || !profileReady}
              onClick={() => void handleSave(true)}
            >
              {L("Save and reload model", "Aplicar y recargar")}
            </button>
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
