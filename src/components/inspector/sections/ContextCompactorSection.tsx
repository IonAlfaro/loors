/** Inspector section of the node that shortens the context. */



import type { InspectorCtx } from "../nodeView";

export function ContextCompactorSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Max characters")}</span>
              <input
                type="number"
                min="200"
                max="32000"
                value={Number(cfg.maxChars ?? 4000)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    maxChars: Number(e.target.value),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Compaction template")}</span>
              <textarea
                rows={5}
                value={String(cfg.template ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { template: e.target.value })
                }
              />
            </label>
          </>
    </>
  );
}
