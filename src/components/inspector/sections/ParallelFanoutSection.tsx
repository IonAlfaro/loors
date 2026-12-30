/** Inspector section of the node that runs branches in parallel. */



import type { InspectorCtx } from "../nodeView";
import { RichText } from "../../RichText";

export function ParallelFanoutSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Isolation with Git worktrees")}</span>
              <select
                value={cfg.useWorktrees === false ? "false" : "true"}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    useWorktrees: e.target.value === "true",
                  })
                }
              >
                <option value="true">
                  {L("Yes — create 2 isolated temporary git worktrees (Best-of-N)")}
                </option>
                <option value="false">
                  {L("No — run both branches in the current workspace")}
                </option>
              </select>
            </label>
            <div className="hw-note">
              {<RichText text={L("Connect <code>branch_a</code> and <code>branch_b</code> to two different agents or strategies, and connect <code>merged</code> to an <strong>LLM Judge</strong> or <strong>Agent</strong> to pick the best solution.")} />}
            </div>
          </>
    </>
  );
}
