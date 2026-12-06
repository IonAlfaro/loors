import { type CustomFieldDef } from "../../../types/graph";


import type { InspectorCtx } from "../nodeView";

export function CustomSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <div className="hw-note">
              Runner: <strong>{String(cfg.runner ?? "shell")}</strong>
            </div>
            {Array.isArray(cfg.customFields) &&
              (cfg.customFields as CustomFieldDef[]).map((f) => (
                <label key={f.key} className="field">
                  <span>
                    {f.label} (<code>{`{{${f.key}}}`}</code>)
                  </span>
                  {f.fieldType === "textarea" ? (
                    <textarea
                      rows={3}
                      value={String(cfg[f.key] ?? f.defaultValue ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { [f.key]: e.target.value })
                      }
                    />
                  ) : (
                    <input
                      type={f.fieldType === "number" ? "number" : "text"}
                      value={String(cfg[f.key] ?? f.defaultValue ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          [f.key]:
                            f.fieldType === "number"
                              ? Number(e.target.value)
                              : e.target.value,
                        })
                      }
                    />
                  )}
                </label>
              ))}
            {cfg.runner === "shell" && (
              <label className="field">
                <span>{L("Command template", "Plantilla de comando")}</span>
                <input
                  type="text"
                  value={String(cfg.commandTemplate ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      commandTemplate: e.target.value,
                    })
                  }
                />
              </label>
            )}
            {cfg.runner === "prompt" && (
              <>
                <label className="field">
                  <span>{L("Prompt template", "Plantilla de prompt")}</span>
                  <textarea
                    rows={4}
                    value={String(cfg.promptTemplate ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        promptTemplate: e.target.value,
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
                  <select
                    value={String(cfg.reasoningEffort ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                  >
                    <option value="">{L("Auto (model default)", "Auto (por defecto del modelo)")}</option>
                    <option value="off">{L("Off (no thinking, fast)", "Off (sin thinking, rápido)")}</option>
                    <option value="low">{L("Low", "Bajo (Low)")}</option>
                    <option value="medium">{L("Medium", "Medio (Medium)")}</option>
                    <option value="high">{L("High", "Alto (High)")}</option>
                  </select>
                </label>
              </>
            )}
            {cfg.runner === "http" && (
              <label className="field">
                <span>URL</span>
                <input
                  type="text"
                  value={String(cfg.httpUrl ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { httpUrl: e.target.value })
                  }
                />
              </label>
            )}
          </>
    </>
  );
}
