/** Workspace override shared by inspector sections that inherit from Task Input. */

import { WorkspaceField } from "./helpers";
import type { InspectorCtx } from "./nodeView";

export function WorkspaceOverrideField({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, node, updateNodeConfig } = ctx;
  return (
    <WorkspaceField
      label={L("Workspace override (optional, multi-project)")}
      value={String(cfg.workspace ?? "")}
      placeholder={L("Empty = inherit from Task Input")}
      onChange={(workspace) => updateNodeConfig(node.id, { workspace })}
    />
  );
}
