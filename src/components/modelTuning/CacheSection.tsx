import { cacheCost, fmtGib } from "./ContextMemoryMeter";
import type { ModelTuningState } from "./useModelTuningState";

/** The precisions worth offering as one choice for K and V; the rest stay in the advanced fields. */
const COMMON_TYPES = ["f16", "q8_0", "q4_0"];

/** One choice for the KV cache precision, priced for the chosen context, plus Flash Attention. */
export function CacheSection({ s }: { s: ModelTuningState }) {
  const { L, profile, patch, saving, maxModelCtx, vForcedFa } = s;
  const cost = cacheCost(s);
  const same = profile.cacheTypeK === profile.cacheTypeV;
  const custom = !same || !COMMON_TYPES.includes(profile.cacheTypeK);
  const quality: Record<string, [string, string]> = {
    f16: ["Full quality", "Calidad completa"],
    q8_0: ["Near lossless", "Casi sin pérdida"],
    q4_0: ["Smallest", "La más ligera"],
  };
  const f16Gib = cost?.gibFor({ k: "f16", v: "f16" }, maxModelCtx);
  const saved = cost && f16Gib != null ? f16Gib - cost.cacheGib : 0;

  return (
    <>
      <div className="tune-field">
        <span className="sheet-label" id="tune-cache-label">{L("Precision", "Precisión")}</span>
        <div className="tune-choice-row" role="radiogroup" aria-labelledby="tune-cache-label">
          {COMMON_TYPES.map((type) => {
            const active = same && profile.cacheTypeK === type;
            const [en, es] = quality[type];
            return (
              <button
                key={type}
                type="button"
                role="radio"
                aria-checked={active}
                className={`tune-choice${active ? " active" : ""}`}
                disabled={saving}
                onClick={() => patch({ cacheTypeK: type, cacheTypeV: type })}
              >
                <b>{type.toUpperCase()}</b>
                <span>{L(en, es)}</span>
                {cost && <span className="tabular-nums">{fmtGib(cost.gibFor({ k: type, v: type }, maxModelCtx))} GiB</span>}
              </button>
            );
          })}
        </div>
        <p className="context-hint">
          {custom
            ? L(`Custom: K ${profile.cacheTypeK.toUpperCase()}, V ${profile.cacheTypeV.toUpperCase()} (set in Advanced).`, `Personalizada: K ${profile.cacheTypeK.toUpperCase()}, V ${profile.cacheTypeV.toUpperCase()} (en Avanzado).`)
            : saved > 0.05
              ? L(`Saves ${fmtGib(saved)} GiB against F16 at this context.`, `Ahorra ${fmtGib(saved)} GiB frente a F16 con este contexto.`)
              : L("Applies to both K and V.", "Se aplica a K y a V.")}
        </p>
      </div>

      <label className="tune-switch-row">
        <span>
          <span className="sheet-label">Flash Attention</span>
          <span className="context-hint">
            {vForcedFa
              ? L("Always on with a quantized V cache.", "Siempre activa con la caché V cuantizada.")
              : L("Faster attention and less memory on most GPUs.", "Atención más rápida y con menos memoria en la mayoría de GPU.")}
          </span>
        </span>
        <input
          type="checkbox"
          role="switch"
          checked={profile.flashAttn || vForcedFa}
          disabled={vForcedFa || saving}
          onChange={(e) => patch({ flashAttn: e.target.checked })}
        />
      </label>
    </>
  );
}
