import { cacheGibAt, contextPicks, memoryFit, rescaleForCacheTypes, shortTokens } from "./kvMemory";
import { KV_TYPES, type ModelTuningState } from "./useModelTuningState";

/**
 * What the chosen context will cost, right under the slider: a bar of weights + cache against the machine's
 * memory, the price of the usual context sizes, and what each cache quantization would save.
 */
export function ContextMemoryMeter({ s }: { s: ModelTuningState }) {
  const { L, locale, profile, patch, memory, maxModelCtx, weightsGb, totalRamGb, freeVramGb, profileReady, saving } = s;
  const exact = memory?.kvBytesPerToken ?? memory?.hybridAttentionKvBytesPerToken ?? null;
  const perToken = exact ?? memory?.approxKvBytesPerToken ?? null;
  // An architecture Loors has no exact layout for gets an upper bound, shown as a range.
  const approximate = exact == null && perToken != null;
  if (!profileReady || perToken == null || weightsGb == null) return null;

  // A hybrid model also keeps a fixed recurrent state, whatever the context.
  const fixedBytes = memory?.kvBytesPerToken != null ? 0
    : approximate ? memory?.approxRecurrentReservedBytes ?? 0
    : memory?.recurrentReservedBytes ?? 0;
  const current = { k: profile.cacheTypeK, v: profile.cacheTypeV };
  const cacheGib = cacheGibAt(perToken, fixedBytes, maxModelCtx);
  const totalGib = weightsGb + cacheGib;
  const budgetGib = totalRamGb ?? 0;
  const fit = memoryFit(totalGib, budgetGib);
  const weightsShare = budgetGib ? Math.min(100, (weightsGb / budgetGib) * 100) : 0;
  const cacheShare = budgetGib ? Math.min(100 - weightsShare, (cacheGib / budgetGib) * 100) : 0;
  const fmt = (gib: number) => (gib >= 10 ? gib.toFixed(0) : gib.toFixed(1));
  const picks = contextPicks(memory?.contextLimit);
  const asCache = (types: { k: string; v: string }) => rescaleForCacheTypes(perToken, current, types);
  const savedVsF16 = cacheGib - cacheGibAt(asCache({ k: "f16", v: "f16" }), fixedBytes, maxModelCtx);

  return (
    <div className="ctx-mem" data-fit={fit}>
      <div className="ctx-mem-head tabular-nums">
        <span className="ctx-mem-total">{approximate ? "≤" : "≈"} {fmt(totalGib)} GiB</span>
        <span className="ctx-mem-split">
          {fmt(weightsGb)} {L("model", "modelo")} + {fmt(cacheGib)} {L("context", "contexto")}
          {budgetGib > 0 && <> · {L("of", "de")} {fmt(budgetGib)} GiB RAM</>}
        </span>
      </div>
      {budgetGib > 0 && (
        <div className="ctx-mem-track" role="img" aria-label={`${fmt(totalGib)} GiB / ${fmt(budgetGib)} GiB`}>
          <div className="ctx-mem-weights" style={{ width: `${weightsShare}%` }} />
          <div className="ctx-mem-cache" style={{ width: `${cacheShare}%` }} />
        </div>
      )}
      {approximate && (
        <p className="context-hint">
          {L(
            "This model's architecture is new to Loors, so the context cost is an upper bound taken from its attention layout; the real cache may be smaller.",
            "La arquitectura de este modelo es nueva para Loors, así que el coste del contexto es un máximo calculado con su capa de atención; el real puede ser menor.",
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

      <div className="ctx-mem-row">
        <span className="ctx-mem-row-label">{L("Context size", "Tamaño de contexto")}</span>
        <div className="ctx-mem-chips">
          {picks.map((tokens) => {
            const gib = cacheGibAt(perToken, fixedBytes, tokens);
            const level = budgetGib ? memoryFit(weightsGb + gib, budgetGib) : "ok";
            return (
              <button
                key={tokens}
                type="button"
                className={`ctx-mem-chip${tokens === maxModelCtx ? " active" : ""}`}
                data-fit={level}
                disabled={saving}
                title={`${tokens.toLocaleString(locale)} tokens · +${fmt(gib)} GiB`}
                onClick={() => patch({ contextSize: tokens })}
              >
                <b>{shortTokens(tokens)}</b>
                <span className="tabular-nums">{fmt(gib)} GiB</span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="ctx-mem-row">
        <span className="ctx-mem-row-label">{L("Cache precision", "Precisión de la caché")}</span>
        <div className="ctx-mem-chips">
          {KV_TYPES.filter((type) => type !== "q5_0" && type !== "iq4_nl").map((type) => {
            const gib = cacheGibAt(asCache({ k: type, v: type }), fixedBytes, maxModelCtx);
            const active = profile.cacheTypeK === type && profile.cacheTypeV === type;
            return (
              <button
                key={type}
                type="button"
                className={`ctx-mem-chip${active ? " active" : ""}`}
                disabled={saving}
                title={L("Applies to K and V", "Se aplica a K y V")}
                onClick={() => patch({ cacheTypeK: type, cacheTypeV: type })}
              >
                <b>{type.toUpperCase()}</b>
                <span className="tabular-nums">{fmt(gib)} GiB</span>
              </button>
            );
          })}
        </div>
      </div>
      {savedVsF16 < -0.05 && (
        <p className="context-hint">
          {L("This cache precision saves", "Esta precisión de caché ahorra")} {fmt(-savedVsF16)} GiB {L("against F16, with a small loss of quality.", "frente a F16, con una ligera pérdida de calidad.")}
        </p>
      )}
      {freeVramGb != null && (
        <p className="context-hint">{L("Free GPU memory now", "Memoria de GPU libre ahora")}: {fmt(freeVramGb)} GiB. {L("Estimates cover weights and cache only.", "Las estimaciones cubren solo pesos y caché.")}</p>
      )}
    </div>
  );
}
