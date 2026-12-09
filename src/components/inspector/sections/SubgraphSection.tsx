import { FolderSearch } from "lucide-react";


import type { InspectorCtx } from "../nodeView";

export function SubgraphSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeTitle, updateNodeConfig, savedWorkflows, handleScanWorkflows, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Sub-workflow .loors.json file", "Archivo .loors.json del Sub-flujo")}</span>
              <input
                type="text"
                placeholder={L("Path to a .loors.json workflow", "Ruta a un flujo .loors.json")}
                value={String(cfg.workflowPath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { workflowPath: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              onClick={handleScanWorkflows}
            >
              <FolderSearch size={14} />
              <span>{L("Choose from Library", "Elegir flujo de Biblioteca")}</span>
            </button>
            {savedWorkflows !== null && (
              <div className="scanned-models">
                {savedWorkflows.length === 0 ? (
                  <div className="hw-note">
                    {L(
                      "No saved workflows in library yet (use Workflows / Import → Save).",
                      "Aún no hay flujos guardados en la biblioteca (usa Flujos / Importar → Guardar)."
                    )}
                  </div>
                ) : (
                  savedWorkflows.map((wf) => (
                    <button
                      key={wf.path}
                      type="button"
                      className="model-pick"
                      onClick={() => {
                        updateNodeTitle(node.id, `Sub: ${wf.name}`);
                        updateNodeConfig(node.id, { workflowPath: wf.path });
                      }}
                    >
                      <span className="model-pick-name">{wf.name}</span>
                      <span className="model-pick-size">.loors.json</span>
                    </button>
                  ))
                )}
              </div>
            )}
            <label className="field">
              <span>{L("Prompt injected into sub-workflow", "Prompt inyectado al sub-flujo")}</span>
              <textarea
                rows={3}
                value={String(cfg.inputTemplate ?? "{{current_prompt}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inputTemplate: e.target.value })
                }
              />
            </label>
          </>
    </>
  );
}
