import {  } from "lucide-react";


import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function VerifierSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, fieldWarning, node } = ctx;
          const runner = String(cfg.runner ?? "command");
          const phase = String(cfg.phase ?? "check");
          const text = (key: string, label: string, rows: number, hint?: string, placeholder?: string) => (
            <label className="field">
              <span>{label}</span>
              <textarea rows={rows} placeholder={placeholder} value={String(cfg[key] ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { [key]: e.target.value })} />
              {hint && <small>{hint}</small>}
            </label>
          );
          return (
            <>
              <label className="field">
                <span>{L("Phase", "Fase")}</span>
                <select value={phase} onChange={(e) => updateNodeConfig(node.id, { phase: e.target.value })}>
                  <option value="check">{L("Check (after the agent)", "Comprobar (después del agente)")}</option>
                  <option value="baseline">{L("Baseline (before the agent)", "Línea base (antes del agente)")}</option>
                </select>
                <small>{phase === "baseline"
                  ? L("Records what the protected files look like now. Put it before the agent; a later Check compares against it.", "Guarda cómo están ahora los ficheros protegidos. Ponlo antes del agente; una comprobación posterior los compara con esto.")
                  : L("Runs the check and gives a verdict: pass, fail or violation.", "Ejecuta la comprobación y da un veredicto: pass, fail o violation (infracción).")}</small>
              </label>
              {text("protectedPaths", L("Protected files or folders", "Ficheros o carpetas protegidos"), 2,
                L("One per line or comma-separated, relative to the project. If the agent changes, deletes or adds anything there, the verdict is 'violation'.", "Uno por línea o separados por comas, relativos al proyecto. Si el agente cambia, borra o añade algo ahí, el veredicto es 'violation'."), "tests\nspec.md")}
              {phase === "baseline" && (
                <>
                <label className="check-inline">
                  <input type="checkbox" checked={cfg.relock === true}
                    onChange={(e) => updateNodeConfig(node.id, { relock: e.target.checked })} />
                  <span>{L("Lock again when the flow comes back", "Volver a bloquear cuando el flujo vuelva")}</span>
                </label>
                <small className="field-hint">{L(
                    "For flows that loop back to whoever wrote these files (the tests go back to QA): the files are locked as they are each time the run passes here, and the log lists what changed. Off, the first lock stays for the whole run.",
                    "Para flujos que vuelven a quien escribió estos ficheros (los tests vuelven a QA): cada vez que la ejecución pasa por aquí se bloquean tal como están, y el registro dice qué cambió. Desactivado, el primer bloqueo se mantiene toda la ejecución.",
                  )}</small>
                </>
              )}
              {phase === "check" && (
                <>
                  <label className="field">
                    <span>{L("How to check", "Cómo comprobar")}</span>
                    <select value={runner} onChange={(e) => updateNodeConfig(node.id, { runner: e.target.value })}>
                      <option value="command">{L("Run a command", "Ejecutar un comando")}</option>
                      <option value="rerun">{L("Run it several times and compare", "Ejecutarlo varias veces y comparar")}</option>
                      <option value="citation">{L("Check that quotes are on their pages", "Comprobar que las citas están en sus páginas")}</option>
                      <option value="none">{L("Only the rules below", "Solo las reglas de abajo")}</option>
                    </select>
                  </label>
                  {(runner === "command" || runner === "rerun") && (
                    <>
                      <label className="field">
                        <span>{L("Command", "Comando")}</span>
                        <input type="text" value={String(cfg.command ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { command: e.target.value })} />
                        {fieldWarning("command", "Enter the command that checks the result.")}
                        <small>{L("Passes when it exits with 0. It may print `SCORE: 0.8` or a last JSON line {\"score\":0.8,\"diagnostics\":[...]}. Use {{verify_seed}} to vary a seed between runs.", "Pasa si termina con 0. Puede imprimir `SCORE: 0.8` o una última línea JSON {\"score\":0.8,\"diagnostics\":[...]}. Usa {{verify_seed}} para variar una semilla entre ejecuciones.")}</small>
                      </label>
                      <label className="field">
                        <span>Docker Image</span>
                        <input type="text" value={String(cfg.dockerImage ?? "")}
                          placeholder={L("Empty = local host · with an image it runs without network", "Vacío = host local · con imagen corre sin red")}
                          onChange={(e) => updateNodeConfig(node.id, { dockerImage: e.target.value })} />
                      </label>
                      <label className="field">
                        <span>{L("Minimum score (optional)", "Puntuación mínima (opcional)")}</span>
                        <input type="number" step="any" value={String(cfg.passScore ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { passScore: e.target.value === "" ? "" : Number(e.target.value) })} />
                      </label>
                    </>
                  )}
                  {runner === "rerun" && (
                    <>
                      <label className="field">
                        <span>{L("Times to run (2-10)", "Veces que se ejecuta (2-10)")}</span>
                        <input type="number" min={2} max={10} value={Number(cfg.repeat ?? 3)}
                          onChange={(e) => updateNodeConfig(node.id, { repeat: Number(e.target.value) })} />
                      </label>
                      <label className="field">
                        <span>{L("The runs must agree on", "Las ejecuciones deben coincidir en")}</span>
                        <select value={String(cfg.agree ?? "stdout")} onChange={(e) => updateNodeConfig(node.id, { agree: e.target.value })}>
                          <option value="stdout">{L("Output", "Salida")}</option>
                          <option value="score">{L("Score", "Puntuación")}</option>
                          <option value="none">{L("Nothing (all must pass)", "Nada (todas deben pasar)")}</option>
                        </select>
                      </label>
                    </>
                  )}
                  {runner === "citation" && (
                    <label className="field">
                      <span>{L("Citations (JSON list)", "Citas (lista JSON)")}</span>
                      <input type="text" value={String(cfg.citationsSource ?? "{{agent_output}}")}
                        onChange={(e) => updateNodeConfig(node.id, { citationsSource: e.target.value })} />
                      <small>{L("Each item needs a url and a quote of at least 12 characters, e.g. [{\"url\":\"https://…\",\"quote\":\"…\"}]. The page is fetched and the quote must be in it.", "Cada elemento necesita url y una cita de al menos 12 caracteres, p. ej. [{\"url\":\"https://…\",\"quote\":\"…\"}]. Se descarga la página y la cita debe estar en ella.")}</small>
                    </label>
                  )}
                  {text("forbiddenPatterns", L("Forbidden patterns (regular expressions)", "Patrones prohibidos (expresiones regulares)"), 2,
                    L("One per line. Searched in the agent's output and in the files below. A match is a 'violation'.", "Uno por línea. Se buscan en la salida del agente y en los ficheros de abajo. Si aparece uno, es 'violation'."), "\\bsorry\\b\nassert\\s+True")}
                  {text("scanPaths", L("Files to search for those patterns", "Ficheros donde buscar esos patrones"), 2)}
                  {text("mustContain", L("Text the output must contain", "Texto que debe contener la salida"), 2,
                    L("One per line. Missing text is a 'fail'.", "Uno por línea. Si falta, es 'fail'."))}
                  <label className="field">
                    <span>{L("What to inspect", "Qué inspeccionar")}</span>
                    <input type="text" value={String(cfg.subjectTemplate ?? "{{agent_output}}")}
                      onChange={(e) => updateNodeConfig(node.id, { subjectTemplate: e.target.value })} />
                    <VarInserter onInsert={(tok) => updateNodeConfig(node.id, { subjectTemplate: tok })} />
                  </label>
                </>
              )}
            </>
          );
}
