import type { Text } from "../../translations/translate.ts";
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
  const quality: Record<string, Text> = {
    f16: "Full quality",
    q8_0: "Near lossless",
    q4_0: "Smallest",
  };
  const f16Gib = cost?.gibFor({ k: "f16", v: "f16" }, maxModelCtx);
  const saved = cost && f16Gib != null ? f16Gib - cost.cacheGib : 0;

  return (
    <>
      <div className="tune-field">
        <span className="sheet-label" id="tune-cache-label">{L("Precision")}</span>
        <div className="tune-choice-row" role="radiogroup" aria-labelledby="tune-cache-label">
          {COMMON_TYPES.map((type) => {
            const active = same && profile.cacheTypeK === type;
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
                <span>{L(quality[type])}</span>
                {cost && <span className="tabular-nums">{fmtGib(cost.gibFor({ k: type, v: type }, maxModelCtx))} GiB</span>}
              </button>
            );
          })}
        </div>
        <p className="context-hint">
          {custom
            ? L("Custom: K {value}, V {value2} (set in Advanced).", { value: profile.cacheTypeK.toUpperCase(), value2: profile.cacheTypeV.toUpperCase() })
            : saved > 0.05
              ? L("Saves {saved} GiB against F16 at this context.", { saved: fmtGib(saved) })
              : L("Applies to both K and V.")}
        </p>
      </div>

      <label className="tune-switch-row">
        <span>
          <span className="sheet-label">Flash Attention</span>
          <span className="context-hint">
            {vForcedFa
              ? L("Always on with a quantized V cache.")
              : L("Faster attention and less memory on most GPUs.")}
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
