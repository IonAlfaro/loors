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
              <span>{L("Estimated memory", "Memoria estimada")}</span>
              <span>
                {weightsGb == null ? "—" : `${weightsGb.toFixed(2)} GiB ${L("weights", "pesos")}`} ·{" "}
                {estimatedKvGb != null ? `${estimatedKvGb.toFixed(2)} GiB KV`
                  : hybridAttentionKvGb != null ? `${hybridAttentionKvGb.toFixed(2)} GiB ${L("attention KV only", "solo KV de atención")}`
                  : approxKvGb != null ? `≤ ${approxKvGb.toFixed(2)} GiB KV`
                  : L("KV unknown", "KV sin estimación")}
              </span>
            </div>
            <div className="vram-bar-track">
              <div className="vram-seg-weights" style={{ width: `${weightsPct}%` }} />
              <div className="vram-seg-kv" style={{ width: `${kvPct}%` }} />
            </div>
            <p className="context-hint" title={L("Excludes runtime buffers and GPU allocation limits.", "No incluye buffers de ejecución ni límites de asignación GPU.")}>{L("Weights and cache only, against total RAM.", "Solo pesos y caché, frente a la RAM total.")}</p>
              </>
            )}
            {runtimeMemory?.modelPath === activePath && (
              <p className="context-hint sheet-mem-live tabular-nums">
                <strong>{(runtimeMemory.residentBytes / 1073741824).toFixed(1)} GiB</strong> {L("in use by llama.cpp", "en uso por llama.cpp")}
                {runtimeMemory.peaks && <> ({L("peak", "pico")} {(runtimeMemory.peaks.residentBytes / 1073741824).toFixed(1)})</>}
                {" · "}{L("context", "contexto")} {runtimeMemory.contextSize.toLocaleString()}
                {runtimeMemory.prefillTotals != null && runtimeMemory.prefillTotals.milliseconds > 0 && <> · {L("prompt", "prompt")} {(1000 * runtimeMemory.prefillTotals.tokens / runtimeMemory.prefillTotals.milliseconds).toFixed(0)} t/s</>}
                {runtimeMemory.generationTotals != null && runtimeMemory.generationTotals.milliseconds > 0 && <> · {L("generation", "generación")} {(1000 * runtimeMemory.generationTotals.tokens / runtimeMemory.generationTotals.milliseconds).toFixed(1)} t/s</>}
              </p>
            )}
            {runtimeMemory?.modelPath === activePath && <details className="sheet-mem-details">
              <summary>{L("Measurement details", "Detalles de las mediciones")}</summary>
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
            </details>}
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

    </>
  );
}
