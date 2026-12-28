import { type CustomFieldDef } from "../../../types/graph";


import type { InspectorCtx } from "../nodeView";
import { NodeEffortField } from "../NodeEffortField";

export function CustomSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node, connectedModel } = ctx;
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
                <NodeEffortField
                  value={String(cfg.reasoningEffort ?? "")}
                  modelPath={String(connectedModel?.data.config.modelPath ?? "")}
                  onChange={(next) => updateNodeConfig(node.id, { reasoningEffort: next })}
                  L={L}
                />
              </>
            )}
            {cfg.runner === "http" && (
              <>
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
                <label className="check-inline">
                  <input type="checkbox" checked={cfg.allowPrivateNetwork === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })} />
                  <span>{L("Allow addresses on private networks", "Permitir direcciones de redes privadas")}</span>
                </label>
              </>
            )}
          </>
    </>
  );
}
