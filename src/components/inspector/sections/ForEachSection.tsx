

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function ForEachSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{locale === "es" ? "Fuente de elementos (JSON array o líneas)" : "Items source (JSON array or lines)"}</span>
              <input
                type="text"
                value={String(cfg.itemsSource ?? "{{agent_output}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { itemsSource: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, { itemsSource: tok })
                }
              />
            </label>
            <div className="u-grid-2">
              <label className="field">
                <span>{locale === "es" ? "Modo de división" : "Split mode"}</span>
                <select
                  value={String(cfg.splitMode ?? "auto")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { splitMode: e.target.value })
                  }
                >
                  <option value="auto">Auto (JSON / lines)</option>
                  <option value="json_array">JSON Array</option>
                  <option value="lines">Lines</option>
                </select>
              </label>
              <label className="field">
                <span>{locale === "es" ? "Máx. items (0 = todos)" : "Max items (0 = all)"}</span>
                <input
                  type="number"
                  min="0"
                  max="1000"
                  value={Number(cfg.maxItems ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxItems: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
              </label>
            </div>
          </>
    </>
  );
}
