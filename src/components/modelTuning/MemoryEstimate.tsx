/** How much memory a model would take with the chosen options. */

import type { ModelTuningState } from "./useModelTuningState";

export function MemoryEstimate({ s }: { s: ModelTuningState }) {
  const {
    locale,
    L,
    activePath,
    runtimeMemory,
    memory,
    maxModelCtx,
    hostContextEstimate,
    weightsGb,
    estimatedKvGb,
    hasContextMeter,
    approxKvGb,
    hybridAttentionKvGb,
    recurrentReservedGb,
    weightsPct,
    kvPct,
  } = s;
  return (
    <>
          <div className="sheet-mem">
            {!hasContextMeter && (
              <>
            <div className="sheet-mem-head tabular-nums">
              <span>{L("Estimated memory")}</span>
              <span>
                {weightsGb == null ? "—" : `${weightsGb.toFixed(2)} GiB ${L("weights")}`} ·{" "}
                {estimatedKvGb != null ? `${estimatedKvGb.toFixed(2)} GiB KV`
                  : hybridAttentionKvGb != null ? `${hybridAttentionKvGb.toFixed(2)} GiB ${L("attention KV only")}`
                  : approxKvGb != null ? `≤ ${approxKvGb.toFixed(2)} GiB KV`
                  : L("KV unknown")}
              </span>
            </div>
            <div className="vram-bar-track">
              <div className="vram-seg-weights" style={{ width: `${weightsPct}%` }} />
              <div className="vram-seg-kv" style={{ width: `${kvPct}%` }} />
            </div>
            <p className="context-hint" title={L("Excludes runtime buffers and GPU allocation limits.")}>{L("Weights and cache only, against total RAM.")}</p>
              </>
            )}
            {runtimeMemory?.modelPath === activePath && (
              <p className="context-hint sheet-mem-live tabular-nums">
                <strong>{(runtimeMemory.residentBytes / 1073741824).toFixed(1)} GiB</strong> {L("in use by llama.cpp")}
                {runtimeMemory.peaks && <> ({L("peak")} {(runtimeMemory.peaks.residentBytes / 1073741824).toFixed(1)})</>}
                {" · "}{L("context")} {runtimeMemory.contextSize.toLocaleString()}
                {runtimeMemory.prefillTotals != null && runtimeMemory.prefillTotals.milliseconds > 0 && <> · {L("prompt")} {(1000 * runtimeMemory.prefillTotals.tokens / runtimeMemory.prefillTotals.milliseconds).toFixed(0)} t/s</>}
                {runtimeMemory.generationTotals != null && runtimeMemory.generationTotals.milliseconds > 0 && <> · {L("generation")} {(1000 * runtimeMemory.generationTotals.tokens / runtimeMemory.generationTotals.milliseconds).toFixed(1)} t/s</>}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && <details className="sheet-mem-details">
              <summary>{L("Measurement details")}</summary>
            {runtimeMemory?.modelPath === activePath && (
              <p className="context-hint">
                <strong>{L("Observed llama.cpp memory")}: {(runtimeMemory.residentBytes / 1073741824).toFixed(2)} GiB</strong>
                {" · "}{L("PID")} {runtimeMemory.pid}
                {" · "}{L("Loaded context")}: {runtimeMemory.contextSize.toLocaleString()}
                {" · "}{L("Virtual address space")}: {(runtimeMemory.virtualBytes / 1073741824).toFixed(2)} GiB.
                {" "}{L("Resident process memory, sampled periodically (5 seconds between probes); not dedicated GPU memory or total system usage.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.macosPhysicalFootprintBytes != null && (
              <p className="context-hint">
                <strong>{L("macOS physical footprint")}: {(runtimeMemory.macosPhysicalFootprintBytes / 1073741824).toFixed(2)} GiB.</strong>
                {" "}{L("Memory charged to the runtime by macOS, not a separate Metal-only counter. Do not add to resident memory.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.prefillTotals != null && runtimeMemory.prefillTotals.milliseconds > 0 && (
              <p className="context-hint">
                <strong>{L("Session prompt evaluation throughput")}:</strong>{" "}
                {(1000 * runtimeMemory.prefillTotals.tokens / runtimeMemory.prefillTotals.milliseconds).toFixed(2)} t/s.
                {" "}{L("Measured generations")}: {runtimeMemory.prefillTotals.measuredGenerations.toLocaleString()}.
                {" "}{L("Uses evaluated tokens reported by the runtime, not total conversation length.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.generationTotals != null && runtimeMemory.generationTotals.milliseconds > 0 && (
              <p className="context-hint">
                <strong>{L("Session generation throughput")}:</strong>{" "}
                {(1000 * runtimeMemory.generationTotals.tokens / runtimeMemory.generationTotals.milliseconds).toFixed(2)} t/s.
                {" "}{L("Measured generations")}: {runtimeMemory.generationTotals.measuredGenerations.toLocaleString()}.
                {" "}{L("Excludes prompt processing and request overhead.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled != null && (
              <p className="context-hint">
                <strong>MTP:</strong>{" "}
                {runtimeMemory.mtpEnabled ? L("Enabled at startup") : L("Not enabled")}.
                {" "}{L("Startup configuration, not measured speculative acceptance.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true && (
              <p className="context-hint">
                <strong>{L("Last completed generation — speculative acceptance")}:</strong>{" "}
                {runtimeMemory.lastSpeculative == null
                  ? L("Not reported")
                  : runtimeMemory.lastSpeculative.drafted === 0
                    ? L("No draft tokens proposed")
                    : `${(100 * runtimeMemory.lastSpeculative.accepted / runtimeMemory.lastSpeculative.drafted).toFixed(1)}% (${runtimeMemory.lastSpeculative.accepted.toLocaleString()} / ${runtimeMemory.lastSpeculative.drafted.toLocaleString()})`}.
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true && runtimeMemory.speculativeTotals != null && runtimeMemory.speculativeTotals.measuredGenerations > 0 && (
              <p className="context-hint">
                <strong>{L("Session speculative acceptance")}:</strong>{" "}
                {runtimeMemory.speculativeTotals.drafted > 0
                  ? `${(100 * runtimeMemory.speculativeTotals.accepted / runtimeMemory.speculativeTotals.drafted).toFixed(1)}% (${runtimeMemory.speculativeTotals.accepted.toLocaleString()} / ${runtimeMemory.speculativeTotals.drafted.toLocaleString()})`
                  : L("No draft tokens proposed")}.
                {" "}{L("Measured generations")}: {runtimeMemory.speculativeTotals.measuredGenerations.toLocaleString()}.
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.mtpEnabled === true &&
              runtimeMemory.mtpObservations != null &&
              runtimeMemory.mtpObservations.generation.measuredGenerations > 0 &&
              runtimeMemory.mtpObservations.generation.milliseconds > 0 &&
              runtimeMemory.mtpObservations.speculation.drafted > 0 && (
              <p className="context-hint">
                <strong>{L("Paired MTP measurements")}:</strong>{" "}
                {(1000 * runtimeMemory.mtpObservations.generation.tokens / runtimeMemory.mtpObservations.generation.milliseconds).toFixed(1)} tok/s
                {" · "}{(100 * runtimeMemory.mtpObservations.speculation.accepted / runtimeMemory.mtpObservations.speculation.drafted).toFixed(1)}%
                {" · "}{runtimeMemory.mtpObservations.generation.measuredGenerations.toLocaleString()} {L("generations")}.
                {" "}{L("Same timing samples; not a comparison against MTP disabled.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.moeOffloadMode != null && runtimeMemory.moeOffloadMode !== "none" && (
              <p className="context-hint">
                <strong>{L("Requested MoE CPU placement")}:</strong>{" "}
                {runtimeMemory.moeOffloadMode === "small_partial" ? L("Small partial offload")
                  : runtimeMemory.moeOffloadMode === "partial" ? L("Partial offload")
                  : runtimeMemory.moeOffloadMode === "dynamic_partial" ? L("Dynamic partial offload")
                  : runtimeMemory.moeOffloadMode === "full" ? L("Full expert offload")
                  : L("Unknown")}.
                {typeof runtimeMemory.moeRequestedCpuLayers === "number" && Number.isSafeInteger(runtimeMemory.moeRequestedCpuLayers) && runtimeMemory.moeRequestedCpuLayers > 0 && (
                  <> {L("Requested CPU expert layers")}: {runtimeMemory.moeRequestedCpuLayers.toLocaleString()}.</>
                )}
                {typeof runtimeMemory.moeRequestedExpertWeightBytes === "number" && Number.isSafeInteger(runtimeMemory.moeRequestedExpertWeightBytes) && runtimeMemory.moeRequestedExpertWeightBytes > 0 && (
                  <> {L("Routed expert weight storage requested on CPU (not measured RAM or freed VRAM)")}: {(runtimeMemory.moeRequestedExpertWeightBytes / (1024 ** 3)).toLocaleString(undefined, { maximumFractionDigits: 3 })} GiB.</>
                )}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.memoryRetryUsed && (
              <p className="context-hint">
                {L("Runtime memory placement has changed. Effective microbatch: ")}
                {runtimeMemory.effectiveUbatchSize?.toLocaleString()}.
                {" "}{L("Your saved tuning profile is unchanged.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.amdGpuMemory && (
              <p className="context-hint">
                <strong>AMDGPU (DRM):</strong>
                {" "}VRAM: {runtimeMemory.amdGpuMemory.vramBytes == null ? "—" : `${(runtimeMemory.amdGpuMemory.vramBytes / 1073741824).toFixed(2)} GiB`}
                {" · "}GTT: {runtimeMemory.amdGpuMemory.gttBytes == null ? "—" : `${(runtimeMemory.amdGpuMemory.gttBytes / 1073741824).toFixed(2)} GiB`}.
                {" "}{L("Observed resident memory attributed to DRM clients; shared buffers may overlap. Do not add to process RAM.")}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && (runtimeMemory.nvidiaGpuMemory?.length ?? 0) > 0 && (
              <div className="context-hint">
                <strong>NVIDIA (nvidia-smi)</strong>
                {runtimeMemory.nvidiaGpuMemory?.map((gpu) => (
                  <div key={gpu.gpuUuid} title={gpu.gpuUuid}>
                    {gpu.gpuUuid.slice(0, 20)}…: {gpu.usedBytes == null
                      ? L("Unavailable")
                      : `${(gpu.usedBytes / 1073741824).toFixed(2)} GiB`}
                  </div>
                ))}
                {L("Compute-process memory reported by the driver. Windows WDDM and other configurations may not expose it.")}
              </div>
            )}
            {runtimeMemory?.modelPath === activePath && (runtimeMemory.windowsGpuMemory?.length ?? 0) > 0 && (
              <div className="context-hint">
                <strong>{L("Windows GPU process counters")}</strong>
                {runtimeMemory.windowsGpuMemory?.map((gpu) => (
                  <div key={gpu.adapterId}>
                    {gpu.adapterId}: {L("Dedicated")} {gpu.dedicatedBytes == null ? "—" : `${(gpu.dedicatedBytes / 1073741824).toFixed(2)} GiB`}
                    {" · "}{L("Shared##feminine")} {gpu.sharedBytes == null ? "—" : `${(gpu.sharedBytes / 1073741824).toFixed(2)} GiB`}
                  </div>
                ))}
                {L("OS counters may overlap NVIDIA measurements and resident process memory. Do not add them.")}
              </div>
            )}
            {runtimeMemory?.modelPath === activePath && runtimeMemory.peaks && (
              <div className="context-hint">
                <strong>{L("Observed peaks since runtime startup")}</strong>
                <div>{L("Resident memory")}: {(runtimeMemory.peaks.residentBytes / 1073741824).toFixed(2)} GiB
                  {" · "}{L("Virtual address space")}: {(runtimeMemory.peaks.virtualBytes / 1073741824).toFixed(2)} GiB</div>
                {runtimeMemory.peaks.macosPhysicalFootprintBytes != null && <div>{L("macOS physical footprint")}: {(runtimeMemory.peaks.macosPhysicalFootprintBytes / 1073741824).toFixed(2)} GiB</div>}
                {runtimeMemory.peaks.amdVramBytes != null && <div>AMD VRAM: {(runtimeMemory.peaks.amdVramBytes / 1073741824).toFixed(2)} GiB</div>}
                {runtimeMemory.peaks.amdGttBytes != null && <div>AMD GTT: {(runtimeMemory.peaks.amdGttBytes / 1073741824).toFixed(2)} GiB</div>}
                {Object.entries(runtimeMemory.peaks.nvidiaBytesByUuid).map(([uuid, bytes]) => (
                  <div key={uuid} title={uuid}>NVIDIA {uuid.slice(0, 20)}…: {(bytes / 1073741824).toFixed(2)} GiB</div>
                ))}
                {Object.values(runtimeMemory.peaks.windowsGpuByAdapter ?? {}).map((gpu) => (
                  <div key={gpu.adapterId}>Windows {gpu.adapterId}: {L("Dedicated")} {gpu.dedicatedBytes == null ? "—" : `${(gpu.dedicatedBytes / 1073741824).toFixed(2)} GiB`}
                    {" · "}{L("Shared##feminine")} {gpu.sharedBytes == null ? "—" : `${(gpu.sharedBytes / 1073741824).toFixed(2)} GiB`}</div>
                ))}
                {runtimeMemory.peaks.sampleCount.toLocaleString()} {L("samples. Independent maxima, not simultaneous or additive. Short spikes may be missed.")}
              </div>
            )}
            </details>}
            {hybridAttentionKvGb != null && (
              <p className="context-hint">{recurrentReservedGb != null
                ? L("Hybrid model: the memory bar and context estimate include attention KV and reserved base recurrent state.")
                : L("Hybrid model: only full-attention KV is estimated. Recurrent state is unknown, so the combined cache estimate is unavailable.")}</p>
            )}
            {memory?.recurrentBytesPerSequence != null && (
              <p className="context-hint">
                {L("Base recurrent state (F32) per sequence: ")}
                {(memory.recurrentBytesPerSequence / 1048576).toFixed(1)} MiB.
                {memory.recurrentSequenceReserve != null && recurrentReservedGb != null && (
                  <>{" "}{L("Reserved for")} {memory.recurrentSequenceReserve} {L("sequences")}: {(recurrentReservedGb * 1024).toFixed(1)} MiB.</>
                )}
                {" "}{L("Actual runtime slots and rollback snapshots may increase consumption.")}
              </p>
            )}
            {hostContextEstimate != null && (
              <p className="context-hint">
                {hostContextEstimate === 0
                  ? L("No room for the minimum KV context in the conservative host RAM budget.")
                  : L("Estimated host RAM context ceiling: ") + hostContextEstimate.toLocaleString(locale) + " " + L("tokens")}
                {" "}{L("Not a GPU limit or a guarantee of successful allocation.")}
              </p>
            )}
            {hostContextEstimate != null && maxModelCtx > hostContextEstimate && (
              <p className="context-hint" role="status">{L("Selected context exceeds the conservative host memory estimate; GPU offload or reducing context may be necessary.")}</p>
            )}
            {memory?.contextLimit != null && maxModelCtx > memory.contextLimit && (
              <p className="context-hint">{L("Selected context exceeds the model metadata limit.")}</p>
            )}
          </div>

    </>
  );
}
