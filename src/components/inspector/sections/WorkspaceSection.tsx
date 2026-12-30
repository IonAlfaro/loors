/** Inspector section of the project folder node. */



import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";
import { RichText } from "../../RichText";

export function WorkspaceSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <WorkspaceField
              label={L("Project folder (Workspace)")}
              value={String(cfg.path ?? "")}
              placeholder={L("e.g. C:\\Users\\...\\my-project")}
              onChange={(val) => updateNodeConfig(node.id, { path: val })}
            />
            <label className="check-inline">
              <input
                type="checkbox"
                checked={cfg.inlineExec === true}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inlineExec: e.target.checked })
                }
              />
              <span>{L("Use as inline step (show exec ports)")}</span>
            </label>
            <div className="hw-note">
              {<RichText text={L("Two ways to use it:<br/>• <strong>Pluggable</strong>: connect its <code>workspace</code> port to the <code>workspace</code> port of an Agent, Shell, or RAG node.<br/>• <strong>Inline</strong>: enable the toggle above to chain <code>exec → exec</code>.")} />}
            </div>
          </>
    </>
  );
}
