

import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function GitCheckpointSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, nodes, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Git Checkpoint mode", "Modo de Git Checkpoint")}</span>
              <select
                value={String(cfg.mode ?? "diff")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="diff">Capturar git diff ({"{{git_diff}}"})</option>
                <option value="snapshot">Crear snapshot seguro (git stash create)</option>
                <option value="rollback">Rollback de cambios no confirmados</option>
                <option value="delivery_branch">{L("Create delivery branch and worktree", "Crear rama y worktree de entrega")}</option>
                <option value="delivery_publish">{L("Commit and push delivery", "Hacer commit y push de la entrega")}</option>
              </select>
            </label>
            {cfg.mode === "delivery_branch" && (
              <label className="field">
                <span>{L("Git remote", "Remoto de Git")}</span>
                <input
                  value={String(cfg.remote ?? "origin")}
                  onChange={(e) => updateNodeConfig(node.id, { remote: e.target.value })}
                />
              </label>
            )}
            {cfg.mode === "delivery_publish" && (
              <label className="field">
                <span>{L("Delivery branch node", "Nodo de rama de entrega")}</span>
                <select
                  value={String(cfg.branchNodeId ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { branchNodeId: e.target.value })}
                >
                  <option value="">{L("Select a node", "Selecciona un nodo")}</option>
                  {nodes
                    .filter((candidate) => candidate.data.kind === "git_checkpoint" && candidate.data.config.mode === "delivery_branch")
                    .map((candidate) => (
                      <option key={candidate.id} value={candidate.id}>{candidate.data.title}</option>
                    ))}
                </select>
              </label>
            )}
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
    </>
  );
}
