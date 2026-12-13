import type { ModelTuningState } from "./useModelTuningState";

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
              <p className="context-hint">{L("Room for the conversation and the reply. Auto sizes it to the memory you have.", "Espacio para la conversación y la respuesta. Auto lo ajusta a la memoria disponible.")}</p>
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

    </>
  );
}
