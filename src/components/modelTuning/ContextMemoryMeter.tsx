import { cacheGibAt, memoryFit, rescaleForCacheTypes, type CacheTypes } from "./kvMemory";
import type { ModelTuningState } from "./useModelTuningState";

export const fmtGib = (gib: number) => (gib >= 10 ? gib.toFixed(0) : gib.toFixed(1));

/**
 * What the cache costs per token and the fixed state a hybrid model keeps, or null when the model has no
 * estimate. Shared by the memory meter and the cache precision choice.
 */
export function cacheCost(s: ModelTuningState) {
  const { profile, memory, weightsGb, profileReady } = s;
  const exact = memory?.kvBytesPerToken ?? memory?.hybridAttentionKvBytesPerToken ?? null;
  const perToken = exact ?? memory?.approxKvBytesPerToken ?? null;
  if (!profileReady || perToken == null || weightsGb == null) return null;
  // An architecture Loors has no exact layout for gets an upper bound, shown as a range.
  const approximate = exact == null;
  // A hybrid model also keeps a fixed recurrent state, whatever the context.
  const fixedBytes = memory?.kvBytesPerToken != null ? 0
    : approximate ? memory?.approxRecurrentReservedBytes ?? 0
    : memory?.recurrentReservedBytes ?? 0;
  const current = { k: profile.cacheTypeK, v: profile.cacheTypeV };
  const gibFor = (types: CacheTypes, contextTokens: number) =>
    cacheGibAt(rescaleForCacheTypes(perToken, current, types), fixedBytes, contextTokens);
  return { perToken, fixedBytes, approximate, weightsGb, gibFor, cacheGib: cacheGibAt(perToken, fixedBytes, s.maxModelCtx) };
}

/** Weights + cache for the chosen context against the machine's memory: a total, a legend and one bar. */
export function ContextMemoryMeter({ s }: { s: ModelTuningState }) {
  const { L, totalRamGb, freeVramGb, sharedGpuMemory } = s;
  const cost = cacheCost(s);
  if (!cost) return null;
  const { approximate, weightsGb, cacheGib } = cost;
  const totalGib = weightsGb + cacheGib;
  const budgetGib = totalRamGb ?? 0;
  const fit = memoryFit(totalGib, budgetGib);
  const weightsShare = budgetGib ? Math.min(100, (weightsGb / budgetGib) * 100) : 0;
  const cacheShare = budgetGib ? Math.min(100 - weightsShare, (cacheGib / budgetGib) * 100) : 0;

  return (
    <div className="ctx-mem" data-fit={fit}>
      <div className="ctx-mem-head tabular-nums">
        <span className="ctx-mem-total">{approximate ? "≤" : "≈"} {fmtGib(totalGib)} GiB</span>
        {budgetGib > 0 && <span className="ctx-mem-split">{L("of", "de")} {fmtGib(budgetGib)} GiB RAM</span>}
      </div>
      {budgetGib > 0 && (
        <div className="ctx-mem-track" role="img" aria-label={`${fmtGib(totalGib)} GiB / ${fmtGib(budgetGib)} GiB`}>
          <div className="ctx-mem-weights" style={{ width: `${weightsShare}%` }} />
          <div className="ctx-mem-cache" style={{ width: `${cacheShare}%` }} />
        </div>
      )}
      <div className="ctx-mem-legend tabular-nums">
        <span><i className="ctx-mem-dot is-weights" />{L("Model", "Modelo")} {fmtGib(weightsGb)} GiB</span>
        <span><i className="ctx-mem-dot is-cache" />{L("Context cache", "Caché de contexto")} {fmtGib(cacheGib)} GiB</span>
        {freeVramGb != null && <span className="ctx-mem-legend-end">{sharedGpuMemory ? L("Shared GPU memory free", "Memoria GPU compartida libre") : L("GPU free", "GPU libre")} {fmtGib(freeVramGb)} GiB</span>}
      </div>
      {approximate && (
        <p className="context-hint">
          {L(
            "Loors has no exact layout for this model (a new architecture, or one with an MTP head), so the context cost is an upper bound taken from its attention layout; the real cache may be smaller.",
            "Loors no tiene un esquema exacto para este modelo (arquitectura nueva o con cabeza MTP), así que el coste del contexto es un máximo calculado con su capa de atención; el real puede ser menor.",
          )}
        </p>
      )}
      {fit !== "ok" && budgetGib > 0 && (
        <p className="ctx-mem-warn" role="status">
          {fit === "over"
            ? L("This will not fit in RAM alone. Lower the context, use a lighter cache, or offload to the GPU.", "No cabrá solo en RAM. Baja el contexto, usa una caché más ligera o descarga capas a la GPU.")
            : L("Little room left for the system and other apps.", "Queda poco margen para el sistema y otras aplicaciones.")}
        </p>
      )}
    </div>
  );
}
