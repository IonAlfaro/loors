/** Inspector section of the node that indexes documents. */



import type { InspectorCtx } from "../nodeView";

export function KnowledgeIngestSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Sources (one per line)")}</span>
              <textarea rows={6} value={String(cfg.sources ?? "")} placeholder="https://arxiv.org/abs/..."
                onChange={(e) => updateNodeConfig(node.id, { sources: e.target.value })} />
              <small>{L("Web addresses or files of the project.")}</small>
            </label>
            <label className="field">
              <span>{L("Save in folder")}</span>
              <input type="text" value={String(cfg.folder ?? ".loors/sources")}
                onChange={(e) => updateNodeConfig(node.id, { folder: e.target.value })} />
              <small>{L("Point a Knowledge node's sub-folder here to search it.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.index !== false}
                onChange={(e) => updateNodeConfig(node.id, { index: e.target.checked })} />
              <span>{L("Refresh the knowledge index afterwards")}</span>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.allowPrivateNetwork === true}
                onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })} />
              <span>{L("Allow addresses on private networks")}</span>
            </label>
          </>
    </>
  );
}
