/** Inspector section of the memory node. */



import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function MemoryFileSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Mode")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="read">{L("Read file into {{memory}}")}</option>
                <option value="append">{L("Append entry (append)")}</option>
                <option value="write">{L("Overwrite file (write)")}</option>
              </select>
            </label>
            <label className="field">
              <span>{L("Relative path in workspace")}</span>
              <input
                type="text"
                value={String(cfg.filePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { filePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Template (for append / write)")}</span>
              <textarea
                rows={4}
                value={String(cfg.template ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { template: e.target.value })
                }
              />
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
    </>
  );
}
