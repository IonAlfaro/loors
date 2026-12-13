import { ArrowUpRight } from "lucide-react";


import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function TaskInputSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, modelNode, jumpToNode, cfg, fieldWarning, node } = ctx;
  return (
    <>
          <>
            <WorkspaceField
              label={L("Project folder", "Carpeta del proyecto")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("e.g. ~/projects/my-app", "Ej: ~/proyectos/mi-app")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            {fieldWarning("workspace", "Choose a valid project folder.")}
            <label className="field">
              <span>{L("What should the agent do?", "¿Qué debe hacer el agente?")}</span>
              <textarea
                rows={5}
                value={String(cfg.prompt ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { prompt: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Files to keep from this run", "Archivos a conservar de este run")}</span>
              <textarea
                rows={2}
                placeholder="report.pdf, out/*.csv"
                value={String(cfg.artifacts ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { artifacts: e.target.value })}
              />
              <small>{L("Paths inside the project folder; * works in the file name. Files the run creates or changes can be downloaded from the Inbox.", "Rutas dentro de la carpeta del proyecto; * vale en el nombre. Los archivos que el run cree o cambie se descargan desde la Bandeja.")}</small>
            </label>
            <details className="inspector-disclosure">
              <summary>{L("Publish for operators", "Publicar para operadores")}</summary>
              <label className="field">
                <span>{L("Operators can launch this workflow from the Inbox", "Los operadores pueden lanzar este flujo desde la Bandeja")}</span>
                <input
                  type="checkbox"
                  checked={cfg.publishedForOperators === true}
                  onChange={(e) => updateNodeConfig(node.id, { publishedForOperators: e.target.checked })}
                />
              </label>
              <label className="field">
                <span>{L("Description", "Descripción")}</span>
                <input
                  type="text"
                  value={String(cfg.description ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { description: e.target.value })}
                />
              </label>
              <label className="field">
                <span>{L("Inputs (JSON Schema)", "Entradas (JSON Schema)")}</span>
                <textarea
                  rows={5}
                  placeholder={'{"type":"object","required":["month"],"properties":{"month":{"type":"string","title":"Month"}}}'}
                  value={String(cfg.inputSchema ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { inputSchema: e.target.value })}
                />
                <small>{L("Use {{input.name}} in the instructions above to place a value; otherwise the inputs are appended.", "Usa {{input.nombre}} en las instrucciones de arriba para colocar un valor; si no, se añaden al final.")}</small>
              </label>
            </details>
            {modelNode && (
              <button type="button" className="btn-secondary harness-next-step" onClick={() => jumpToNode(modelNode)}>
                {L("Next: choose a model", "Siguiente: elegir un modelo")} <ArrowUpRight size={14} />
              </button>
            )}
            <details className="inspector-disclosure">
              <summary>{L("Run limits", "Límites de ejecución")}</summary>
              <div className="u-grid-2">
                <label className="field">
                  <span>{locale === "es" ? "Límite llamadas LLM (0 = ∞)" : "Max LLM calls (0 = ∞)"}</span>
                  <input
                    type="number"
                    min="0"
                    max="1000"
                    value={Number(cfg.maxLlmCalls ?? 0)}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        maxLlmCalls: Math.max(0, Number(e.target.value)),
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>{locale === "es" ? "Timeout máx. min (0 = ∞)" : "Max run mins (0 = ∞)"}</span>
                  <input
                    type="number"
                    min="0"
                    max="1440"
                    value={Number(cfg.maxRunMinutes ?? 0)}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        maxRunMinutes: Math.max(0, Number(e.target.value)),
                      })
                    }
                  />
                </label>
              </div>
            </details>
          </>
    </>
  );
}
