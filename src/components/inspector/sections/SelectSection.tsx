

import type { InspectorCtx } from "../nodeView";

export function SelectSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Strategy", "Estrategia")}</span>
              <select value={String(cfg.strategy ?? "best_score")} onChange={(e) => updateNodeConfig(node.id, { strategy: e.target.value })}>
                <option value="best_score">{L("Best score", "Mejor puntuación")}</option>
                <option value="first_pass">{L("First that passed", "El primero que pasó")}</option>
                <option value="merge">{L("Merge all that qualify", "Juntar todos los que cumplen")}</option>
              </select>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.requirePass !== false}
                onChange={(e) => updateNodeConfig(node.id, { requirePass: e.target.checked })} />
              <span>{L("Only attempts that passed a Verifier", "Solo intentos que pasaron un Verifier")}</span>
              <small>{L("Off: any finished attempt may be chosen (never one that broke a rule).", "Desactivado: puede elegirse cualquier intento terminado (nunca uno que incumpla una regla).")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.dedupe !== false}
                onChange={(e) => updateNodeConfig(node.id, { dedupe: e.target.checked })} />
              <span>{L("Ignore attempts that repeat an earlier result", "Ignorar intentos que repiten un resultado anterior")}</span>
            </label>
          </>
    </>
  );
}
