/** Inspector section of the output node. */



import type { InspectorCtx } from "../nodeView";

export function OutputSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <label className="field">
            <span>{L("Output label")}</span>
            <input
              type="text"
              value={String(cfg.label ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { label: e.target.value })
              }
            />
          </label>
    </>
  );
}
