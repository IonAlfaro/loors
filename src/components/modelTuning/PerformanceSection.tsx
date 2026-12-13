import type { ModelTuningState } from "./useModelTuningState";

/** GPU offload and the sampling temperature. */
export function PerformanceSection({ s }: { s: ModelTuningState }) {
  const { L, profile, patch, saving } = s;
  const mode = profile.gpuLayers === -2 ? "auto" : profile.gpuLayers === -1 ? "all" : "manual";
  const modes = [
    { id: "auto", label: L("Auto", "Auto"), value: -2 },
    { id: "all", label: L("All", "Todas"), value: -1 },
    { id: "manual", label: L("Manual", "Manual"), value: 32 },
  ] as const;
  return (
    <>
      <div className="tune-field">
        <div className="sheet-row-top">
          <span className="sheet-label" id="tune-gpu-label">{L("GPU layers", "Capas en GPU")}</span>
          <div className="seg-group" role="radiogroup" aria-labelledby="tune-gpu-label">
            {modes.map((m) => (
              <button
                key={m.id}
                type="button"
                role="radio"
                aria-checked={mode === m.id}
                className={`seg-item ${mode === m.id ? "active" : ""}`}
                disabled={saving}
                onClick={() => { if (mode !== m.id) patch({ gpuLayers: m.value }); }}
              >
                {m.label}
              </button>
            ))}
          </div>
        </div>
        {mode === "manual" && (
          <div className="tune-slider-row">
            <input
              type="range"
              className="clean-slider"
              aria-labelledby="tune-gpu-label"
              min="0"
              max="128"
              step="1"
              value={profile.gpuLayers}
              onChange={(e) => patch({ gpuLayers: Number(e.target.value) })}
            />
            <span className="sheet-readout tabular-nums">{profile.gpuLayers}</span>
          </div>
        )}
        <p className="context-hint">
          {mode === "auto"
            ? L("llama.cpp fits as many layers as memory allows.", "llama.cpp coloca en la GPU tantas capas como quepan.")
            : mode === "all"
              ? L("Every layer on the GPU (-ngl 999).", "Todas las capas en la GPU (-ngl 999).")
              : L("A fixed number of layers on the GPU (-ngl); the rest run on the CPU.", "Un número fijo de capas en la GPU (-ngl); el resto va a la CPU.")}
        </p>
      </div>

      <div className="tune-field">
        <div className="sheet-row-top">
          <label className="sheet-label" htmlFor="model-temperature">{L("Temperature", "Temperatura")}</label>
          <span className="sheet-readout tabular-nums">{profile.temperature.toFixed(2)}</span>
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
    </>
  );
}
