/** Inspector section of the node that limits a loop. */



import { useGraphStore } from "../../../store/useGraphStore";
import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";
import { tr } from "../../../translations/translate.ts";

export function LoopGuardSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  const nodes = useGraphStore((s) => s.nodes);
  const iterators = nodes.filter((n) => n.data.kind === "for_each");
  return (
    <>
          <>
            <label className="field">
              <span>
                {tr(locale, "Max iterations (0 = Continuous / Unlimited)")}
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
                  {tr(locale, "Unlimited (∞)")}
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
              <span>{L("Count again for each item of")}</span>
              <select
                value={String(cfg.resetEach ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { resetEach: e.target.value })}
              >
                <option value="">{L("Never: one count for the whole run")}</option>
                {iterators.map((n) => (
                  <option key={n.id} value={n.id}>{n.data.title}</option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>
                {tr(locale, "Retry feedback template")}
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
              <span>{L("Stop when scores stall (number of scores, 0 = off)")}</span>
              <input type="number" min={0} max={1000} value={Number(cfg.stagnationWindow ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { stagnationWindow: Math.max(0, Number(e.target.value)) })} />
              <small>{L("Compares the last scores written by Verifiers with the best before them. Wire the 'stalled' port to a Human Gate or an Output; with nothing wired the run ends.")}</small>
            </label>
            {Number(cfg.stagnationWindow ?? 0) > 0 && (
              <label className="field">
                <span>{L("Improvement that counts")}</span>
                <input type="number" step="0.01" min={0} value={Number(cfg.minImprovement ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { minImprovement: Math.max(0, Number(e.target.value)) })} />
              </label>
            )}
          </>
    </>
  );
}
