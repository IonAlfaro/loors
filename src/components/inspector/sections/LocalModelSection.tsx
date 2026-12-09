import { Settings } from "lucide-react";


import type { InspectorCtx } from "../nodeView";

export function LocalModelSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, openTuningModal, runtimeLabel, renderModelSelect, cfg, fieldWarning, node } = ctx;
  return (
    <>
          <>
            <div className="field">
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <span>{L("Model for this workflow", "Modelo de este flujo de trabajo")}</span>
                <span className="runtime-mini-tag">{runtimeLabel}</span>
              </div>
              <div className="u-row-6">
                {renderModelSelect(node)}
                <button
                  type="button"
                  className="btn-secondary"
                  style={{ padding: "0 9px", flexShrink: 0 }}
                  disabled={!String(cfg.modelPath ?? "").trim()}
                  title={L("Model options (context, KV cache, compaction, GPU, temperature)", "Opciones del modelo (contexto, KV cache, compactación, GPU, temperatura)")}
                  onClick={() => openTuningModal(String(cfg.modelPath ?? ""))}
                >
                  <Settings size={14} />
                </button>
              </div>
            </div>

            {fieldWarning("modelPath", "Select a local GGUF or API model.")}
            <div className="hw-note">
              {locale === "es"
                ? "El tamaño de contexto, KV Cache, capas GPU, temperatura y umbral de compactación se gestionan desde el botón de opciones (⚙) junto al modelo."
                : "Context size, KV cache, GPU layers, temperature, and compaction threshold are managed via the settings gear next to the model."}
            </div>
          </>
    </>
  );
}
