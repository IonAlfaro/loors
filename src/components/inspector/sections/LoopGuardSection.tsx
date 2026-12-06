

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function LoopGuardSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Máximo de iteraciones (0 = Continuo / Sin límite)"
                  : "Max iterations (0 = Continuous / Unlimited)"}
              </span>
              <div className="u-row-6 u-items-center">
                <input
                  type="number"
                  min="0"
                  max="10000"
                  className="u-flex-1"
                  value={Number(cfg.maxIterations ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxIterations: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxIterations ?? 0) === 0 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxIterations: 0 })}
                >
                  Continuo (∞)
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxIterations ?? 0) === 10 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxIterations: 10 })}
                >
                  10
                </button>
              </div>
            </label>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Plantilla de feedback al reintentar"
                  : "Retry feedback template"}
              </span>
              <textarea
                rows={4}
                value={String(cfg.feedbackTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    feedbackTemplate: e.target.value,
                  })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    feedbackTemplate: `${String(cfg.feedbackTemplate ?? "")}\n${tok}`.trim(),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Stop when scores stall (number of scores, 0 = off)", "Parar si las puntuaciones se estancan (nº de puntuaciones, 0 = no)")}</span>
              <input type="number" min={0} max={1000} value={Number(cfg.stagnationWindow ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { stagnationWindow: Math.max(0, Number(e.target.value)) })} />
              <small>{L("Compares the last scores written by Verifiers with the best before them. Wire the 'stalled' port to a Human Gate or an Output; with nothing wired the run ends.", "Compara las últimas puntuaciones de los Verifiers con la mejor anterior. Conecta el puerto 'stalled' a un Human Gate o un Output; sin conectar, el run termina.")}</small>
            </label>
            {Number(cfg.stagnationWindow ?? 0) > 0 && (
              <label className="field">
                <span>{L("Improvement that counts", "Mejora mínima que cuenta")}</span>
                <input type="number" step="0.01" min={0} value={Number(cfg.minImprovement ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { minImprovement: Math.max(0, Number(e.target.value)) })} />
              </label>
            )}
          </>
    </>
  );
}
