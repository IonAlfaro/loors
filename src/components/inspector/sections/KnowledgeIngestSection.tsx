

import type { InspectorCtx } from "../nodeView";

export function KnowledgeIngestSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Sources (one per line)", "Fuentes (una por línea)")}</span>
              <textarea rows={6} value={String(cfg.sources ?? "")} placeholder="https://arxiv.org/abs/..."
                onChange={(e) => updateNodeConfig(node.id, { sources: e.target.value })} />
              <small>{L("Web addresses or files of the project.", "Direcciones web o ficheros del proyecto.")}</small>
            </label>
            <label className="field">
              <span>{L("Save in folder", "Guardar en la carpeta")}</span>
              <input type="text" value={String(cfg.folder ?? ".loors/sources")}
                onChange={(e) => updateNodeConfig(node.id, { folder: e.target.value })} />
              <small>{L("Point a Knowledge node's sub-folder here to search it.", "Apunta aquí la subcarpeta de un nodo Knowledge para buscar en ello.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.index !== false}
                onChange={(e) => updateNodeConfig(node.id, { index: e.target.checked })} />
              <span>{L("Refresh the knowledge index afterwards", "Actualizar el índice de conocimiento después")}</span>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.allowPrivateNetwork === true}
                onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })} />
              <span>{L("Allow addresses on private networks", "Permitir direcciones de redes privadas")}</span>
            </label>
          </>
    </>
  );
}
