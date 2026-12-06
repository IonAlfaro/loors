

import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function MemoryFileSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Mode", "Modo")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="read">{L("Read file into {{memory}}", "Leer archivo en {{memory}}")}</option>
                <option value="append">{L("Append entry (append)", "Añadir entrada (append)")}</option>
                <option value="write">{L("Overwrite file (write)", "Sobrescribir archivo (write)")}</option>
              </select>
            </label>
            <label className="field">
              <span>{L("Relative path in workspace", "Ruta relativa en el workspace")}</span>
              <input
                type="text"
                value={String(cfg.filePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { filePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Template (for append / write)", "Plantilla (para append / write)")}</span>
              <textarea
                rows={4}
                value={String(cfg.template ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { template: e.target.value })
                }
              />
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
    </>
  );
}
