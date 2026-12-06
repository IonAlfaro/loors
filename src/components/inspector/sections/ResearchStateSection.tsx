

import type { InspectorCtx } from "../nodeView";

export function ResearchStateSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const op = String(cfg.op ?? "record");
          const kind = String(cfg.kind ?? "claim");
          const field = (key: string, label: string, hint?: string, placeholder?: string) => (
            <label className="field">
              <span>{label}</span>
              <input type="text" placeholder={placeholder} value={String(cfg[key] ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { [key]: e.target.value })} />
              {hint && <small>{hint}</small>}
            </label>
          );
          return (
            <>
              <label className="field">
                <span>{L("Action", "Acción")}</span>
                <select value={op} onChange={(e) => updateNodeConfig(node.id, { op: e.target.value })}>
                  <option value="record">{L("Record an entry", "Guardar una entrada")}</option>
                  <option value="digest">{L("Read a summary", "Leer un resumen")}</option>
                  <option value="open_claims">{L("Read the open claims", "Leer las hipótesis abiertas")}</option>
                  <option value="dead_ends">{L("Read the dead ends", "Leer los callejones sin salida")}</option>
                  <option value="report">{L("Write a report (for Word / PDF)", "Generar un informe (para Word / PDF)")}</option>
                </select>
                <small>{L("What you read lands in {{custom_output}}.", "Lo que leas queda en {{custom_output}}.")}</small>
              </label>
              {op === "report" && field("title", L("Report title", "Título del informe"), L("Use it as the source of a Create Word or Create PDF node.", "Úsalo como origen de un nodo Create Word o Create PDF."), "Research report")}
              {op === "digest" && field("chars", L("Size limit (characters)", "Límite de tamaño (caracteres)"), undefined, "6000")}
              {op === "record" && (
                <>
                  <label className="field">
                    <span>{L("What to record", "Qué guardar")}</span>
                    <select value={kind} onChange={(e) => updateNodeConfig(node.id, { kind: e.target.value })}>
                      <option value="claim">{L("Claim (hypothesis)", "Hipótesis")}</option>
                      <option value="evidence">{L("Evidence", "Evidencia")}</option>
                      <option value="source">{L("Source", "Fuente")}</option>
                      <option value="dead_end">{L("Dead end", "Callejón sin salida")}</option>
                      <option value="question">{L("Open question", "Pregunta abierta")}</option>
                    </select>
                  </label>
                  {field("key", L("Key", "Clave"),
                    L("Name of the entry. With the same key a repeated run updates it; with no key every run adds a new one.", "Nombre de la entrada. Con la misma clave, repetir el run la actualiza; sin clave cada run añade una nueva."), "c1")}
                  {kind !== "source" && field("text", L("Text", "Texto"), undefined, "{{agent_output}}")}
                  {(kind === "claim" || kind === "question") && field("status", L("Status (optional)", "Estado (opcional)"),
                    kind === "claim" ? L("open, supported or refuted", "open, supported o refuted") : L("open or answered", "open o answered"))}
                  {kind === "evidence" && (
                    <>
                      {field("claim", L("Claim it is about", "Hipótesis a la que se refiere"), undefined, "c1")}
                      {field("stance", L("Stance (optional)", "Postura (opcional)"), L("supports, refutes or neutral", "supports, refutes o neutral"))}
                      {field("source", L("Source (optional)", "Fuente (opcional)"))}
                    </>
                  )}
                  {kind === "dead_end" && field("why", L("Why it was dropped", "Por qué se descartó"))}
                  {kind === "source" && (
                    <>
                      {field("url", "URL")}
                      {field("path", L("or file in the project", "o fichero del proyecto"))}
                    </>
                  )}
                </>
              )}
            </>
          );
}
