

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function CompareDocumentsSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Base document (A)", "Documento base (A)")}</span>
              <input
                type="text"
                placeholder="contratos/v1.docx"
                value={String(cfg.pathA ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { pathA: e.target.value })}
              />
              <VarInserter onInsert={(pathA) => updateNodeConfig(node.id, { pathA })} />
            </label>
            <label className="field">
              <span>{L("Revised document (B)", "Documento revisado (B)")}</span>
              <input
                type="text"
                placeholder="contratos/v2.docx"
                value={String(cfg.pathB ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { pathB: e.target.value })}
              />
              <VarInserter onInsert={(pathB) => updateNodeConfig(node.id, { pathB })} />
            </label>
            <label className="field">
              <span>{L("Context lines around changes", "Líneas de contexto alrededor de cambios")}</span>
              <input
                type="number"
                min={1}
                max={10}
                value={Number(cfg.contextLines ?? 3)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    contextLines: Math.min(10, Math.max(1, Number(e.target.value) || 3)),
                  })
                }
              />
            </label>
            <div className="hw-note">
              {L(
                `Outputs a multi-hunk redline diff with page & clause headers to {{node:${node.id}}}.`,
                `Genera un diff redline multi-bloque con páginas y cláusulas en {{node:${node.id}}}.`
              )}
            </div>
          </>
    </>
  );
}
