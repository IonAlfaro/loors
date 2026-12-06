

import type { InspectorCtx } from "../nodeView";

export function ParallelMapSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Number of attempts (1-16)", "Número de intentos (1-16)")}</span>
              <input type="number" min={1} max={16} value={Number(cfg.count ?? 3)}
                onChange={(e) => updateNodeConfig(node.id, { count: Number(e.target.value) })} />
            </label>
            <label className="field">
              <span>{L("Variants (optional, one per line)", "Variantes (opcional, una por línea)")}</span>
              <textarea rows={3} value={String(cfg.variants ?? "")}
                placeholder={L("Prove it by induction\nSearch for a counterexample", "Demostrarlo por inducción\nBuscar un contraejemplo")}
                onChange={(e) => updateNodeConfig(node.id, { variants: e.target.value })} />
              <small>{L("With variants there is one attempt per line, and each sees its line as {{variant}}. Every attempt also sees {{branch_index}} and {{branch_total}}.", "Con variantes hay un intento por línea, y cada uno ve su línea como {{variant}}. Todos ven también {{branch_index}} y {{branch_total}}.")}</small>
            </label>
            <label className="field">
              <span>{L("Concurrency (1-8)", "Concurrencia (1-8)")}</span>
              <input type="number" min={1} max={8} value={Number(cfg.maxConcurrency ?? 2)}
                onChange={(e) => updateNodeConfig(node.id, { maxConcurrency: Number(e.target.value) })} />
              <small>{L("Attempts running at the same time. A local model usually serves one at a time, so more than 2 rarely helps.", "Intentos a la vez. Un modelo local suele atender uno cada vez, así que más de 2 rara vez ayuda.")}</small>
            </label>
            <label className="field">
              <span>{L("Model calls per attempt (0 = no limit)", "Llamadas al modelo por intento (0 = sin límite)")}</span>
              <input type="number" min={0} value={Number(cfg.branchMaxLlmCalls ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { branchMaxLlmCalls: Number(e.target.value) })} />
            </label>
            <label className="field">
              <span>{L("Seconds per attempt (0 = no limit)", "Segundos por intento (0 = sin límite)")}</span>
              <input type="number" min={0} value={Number(cfg.branchMaxSeconds ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { branchMaxSeconds: Number(e.target.value) })} />
              <small>{L("An attempt that runs out of budget ends as 'exhausted'; the others carry on.", "Un intento que agota su presupuesto termina como 'exhausted'; los demás siguen.")}</small>
            </label>
            <label className="field">
              <span>{L("Result of an attempt", "Resultado de un intento")}</span>
              <input type="text" value={String(cfg.resultTemplate ?? "{{agent_output}}")}
                onChange={(e) => updateNodeConfig(node.id, { resultTemplate: e.target.value })} />
              <small>{L("Read from the attempt's final state, e.g. {{node:Writer}}.", "Se lee del estado final del intento, p. ej. {{node:Redactor}}.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.useWorktrees === true}
                onChange={(e) => updateNodeConfig(node.id, { useWorktrees: e.target.checked })} />
              <span>{L("Give each attempt its own git worktree (the project must be a git repository; changes are only kept as a diff)", "Dar a cada intento su propio worktree de git (el proyecto debe ser un repositorio; los cambios solo se conservan como diff)")}</span>
            </label>
          </>
    </>
  );
}
