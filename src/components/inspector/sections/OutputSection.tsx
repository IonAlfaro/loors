

import type { InspectorCtx } from "../nodeView";

export function OutputSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <label className="field">
            <span>{L("Output label", "Etiqueta de salida")}</span>
            <input
              type="text"
              value={String(cfg.label ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { label: e.target.value })
              }
            />
          </label>
          <label className="check-inline">
            <input
              type="checkbox"
              checked={cfg.result === "incomplete"}
              onChange={(e) =>
                updateNodeConfig(node.id, { result: e.target.checked ? "incomplete" : "" })
              }
            />
            <span>{L("The goal was not reached: end the run as incomplete", "No se logró el objetivo: terminar la ejecución como incompleta")}</span>
          </label>
    </>
  );
}
