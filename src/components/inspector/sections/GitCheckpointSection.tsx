/** Inspector section of the Git checkpoint node. */



import { WorkspaceField } from "../helpers";
import { getNodeTitle } from "../../../i18n";
import type { InspectorCtx } from "../nodeView";

export function GitCheckpointSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, nodes, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Git Snapshot mode")}</span>
              <select
                value={String(cfg.mode ?? "diff")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="diff">{L("Capture git diff ({{git_diff}})")}</option>
                <option value="snapshot">{L("Create a safe snapshot (git stash create)")}</option>
                <option value="rollback">{L("Roll back uncommitted changes")}</option>
                <option value="delivery_branch">{L("Create delivery branch and worktree")}</option>
                <option value="delivery_publish">{L("Commit and push delivery")}</option>
              </select>
            </label>
            {cfg.mode === "delivery_branch" && (
              <label className="field">
                <span>{L("Git remote")}</span>
                <input
                  value={String(cfg.remote ?? "origin")}
                  onChange={(e) => updateNodeConfig(node.id, { remote: e.target.value })}
                />
              </label>
            )}
            {cfg.mode === "delivery_publish" && (
              <label className="field">
                <span>{L("Delivery branch node")}</span>
                <select
                  value={String(cfg.branchNodeId ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { branchNodeId: e.target.value })}
                >
                  <option value="">{L("Select a node")}</option>
                  {nodes
                    .filter((candidate) => candidate.data.kind === "git_checkpoint" && candidate.data.config.mode === "delivery_branch")
                    .map((candidate) => (
                      <option key={candidate.id} value={candidate.id}>{getNodeTitle(candidate.data, locale)}</option>
                    ))}
                </select>
              </label>
            )}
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
