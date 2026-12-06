

import type { InspectorCtx } from "../nodeView";

export function ParallelFanoutSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Isolation with Git worktrees", "Aislamiento con Git worktrees")}</span>
              <select
                value={cfg.useWorktrees === false ? "false" : "true"}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    useWorktrees: e.target.value === "true",
                  })
                }
              >
                <option value="true">
                  {L(
                    "Yes — create 2 isolated temporary git worktrees (Best-of-N)",
                    "Sí — crear 2 git worktrees temporales aislados (Best-of-N)"
                  )}
                </option>
                <option value="false">
                  {L(
                    "No — run both branches in the current workspace",
                    "No — ejecutar ambas ramas sobre el workspace actual"
                  )}
                </option>
              </select>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Conecta <code>branch_a</code> y <code>branch_b</code> a dos agentes
                  o estrategias distintas, y conecta <code>merged</code> a un{" "}
                  <strong>LLM Judge</strong> o <strong>Agent</strong> para elegir la
                  mejor solución.
                </>
              ) : (
                <>
                  Connect <code>branch_a</code> and <code>branch_b</code> to two
                  different agents or strategies, and connect <code>merged</code> to
                  an <strong>LLM Judge</strong> or <strong>Agent</strong> to pick the
                  best solution.
                </>
              )}
            </div>
          </>
    </>
  );
}
