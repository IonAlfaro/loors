

import type { InspectorCtx } from "../nodeView";

export function ConditionSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, updateNodeConfig, cfg, branches, node } = ctx;
  return (
    <>
          <>
          <div className="field">
            <span>{locale === "es" ? "Expresión condicional" : "Condition expression"}</span>
            <input
              type="text"
              placeholder="exit_code == 0"
              value={String(cfg.expression ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { expression: e.target.value })
              }
            />
            <div className="tool-chips" style={{ marginTop: 4 }}>
              {[
                { label: "exit_code == 0", expr: "exit_code == 0" },
                { label: "exit_code != 0", expr: "exit_code != 0" },
                { label: "contains:PASS", expr: "contains:PASS" },
                { label: "iteration < 5", expr: "iteration < 5" },
              ].map((p) => (
                <button
                  key={p.expr}
                  type="button"
                  className={`btn-mini ${String(cfg.expression ?? "").trim() === p.expr ? "active-select" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { expression: p.expr })}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>
          {branches}
          </>
    </>
  );
}
