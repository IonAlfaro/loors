import type { ModelTuningState } from "./useModelTuningState";
import { KV_TYPES } from "./useModelTuningState";
import { ContextMemoryMeter } from "./ContextMemoryMeter";

export function ContextCard({ s }: { s: ModelTuningState }) {
  const {
    locale,
    L,
    profile,
    saving,
    patch,
    maxModelCtx,
    agentParallelism,
    agentContext,
    profileReady,
    compactTokens,
    compactPct,
    vForcedFa,
  } = s;
  return (
    <>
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
              <ContextMemoryMeter s={s} />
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
    </>
  );
}
