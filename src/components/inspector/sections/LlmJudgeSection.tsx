

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";
import { NodeEffortField } from "../NodeEffortField";

export function LlmJudgeSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, branches, node, connectedModel } = ctx;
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
                <NodeEffortField
                  value={String(cfg.reasoningEffort ?? "low")}
                  modelPath={String(connectedModel?.data.config.modelPath ?? "")}
                  onChange={(next) => updateNodeConfig(node.id, { reasoningEffort: next })}
                  L={L}
                />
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
