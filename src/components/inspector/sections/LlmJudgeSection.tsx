

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function LlmJudgeSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, branches, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Review criteria", "Criterios de revisión")}</span>
              <textarea
                rows={4}
                value={String(cfg.rubric ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { rubric: e.target.value })
                }
              />
            </label>
            {branches}
            <details key={node.id} className="inspector-disclosure">
              <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
              <div className="inspector-advanced-fields">
                <label className="field">
                  <span>{L("Only accept pass or fail", "Aceptar únicamente pass o fail")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.strictVerdict !== false}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { strictVerdict: e.target.checked })
                    }
                  />
                </label>
                <label className="field">
                  <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
                  <select
                    value={String(cfg.reasoningEffort ?? "low")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { reasoningEffort: e.target.value })
                    }
                  >
                    <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                    <option value="low">{locale === "es" ? "Bajo (Low · recomendado)" : "Low (recommended)"}</option>
                    <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                    <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
                  </select>
                </label>
                <label className="field">
                  <span>Contexto enviado al Judge</span>
                  <textarea
                    rows={4}
                    value={String(cfg.inputTemplate ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { inputTemplate: e.target.value })
                    }
                  />
                  <VarInserter
                    onInsert={(tok) =>
                      updateNodeConfig(node.id, {
                        inputTemplate: `${String(cfg.inputTemplate ?? "")}\n${tok}`.trim(),
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>Imagen / Screenshot a evaluar (opcional, VLM)</span>
                  <input
                    type="text"
                    placeholder="Ej: .loors/screenshot.png"
                    value={String(cfg.imagePath ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { imagePath: e.target.value })
                    }
                  />
                </label>
              </div>
            </details>
          </>
    </>
  );
}
