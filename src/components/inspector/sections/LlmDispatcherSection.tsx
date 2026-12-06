import { Plus, Trash2 } from "lucide-react";
import {
  getDispatcherRoutes,
  sanitizeRouteId,
  type DispatcherRouteSpec,
} from "../../../types/graph";


import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function LlmDispatcherSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, branches, node } = ctx;
          const routes = getDispatcherRoutes(cfg);
          const updateRoutes = (next: DispatcherRouteSpec[]) =>
            updateNodeConfig(node.id, { routes: next });
          return (
            <>
              <label className="field">
                <span>{L("Classification instructions", "Instrucciones de clasificación")}</span>
                <textarea
                  rows={3}
                  value={String(cfg.instructions ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { instructions: e.target.value })}
                />
              </label>

              <div className="swarm-worker-section-head">
                <h3>{L("Output routes", "Rutas de salida")} <span>{routes.length}</span></h3>
                <button
                  type="button"
                  className="btn-secondary"
                  onClick={() => {
                    let idx = routes.length + 1;
                    while (routes.some((r) => r.id === `route_${idx}`)) idx += 1;
                    updateRoutes([
                      ...routes,
                      { id: `route_${idx}`, label: `Ruta ${idx}`, description: "" },
                    ]);
                  }}
                >
                  <Plus size={14} /> {L("Add route", "Añadir ruta")}
                </button>
              </div>

              {routes.map((route, index) => (
                <div key={`${route.id}-${index}`} className="swarm-worker-card" style={{ padding: 10 }}>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr auto", gap: 6, alignItems: "end" }}>
                    <label className="field">
                      <span>{L("Port ID", "ID Puerto")}</span>
                      <input
                        type="text"
                        defaultValue={route.id}
                        onBlur={(e) => {
                          const nextId = sanitizeRouteId(e.target.value, route.id);
                          if (nextId === route.id || routes.some((r) => r.id === nextId)) {
                            e.target.value = route.id;
                            return;
                          }
                          updateNodeConfig(node.id, { routes: routes.map((r, i) => i === index ? { ...r, id: nextId } : r) }, { from: route.id, to: nextId });
                        }}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Label", "Etiqueta")}</span>
                      <input
                        type="text"
                        value={route.label}
                        onChange={(e) =>
                          updateRoutes(routes.map((r, i) => (i === index ? { ...r, label: e.target.value } : r)))
                        }
                      />
                    </label>
                    {routes.length > 1 && (
                      <button
                        type="button"
                        className="btn-secondary"
                        style={{ padding: "6px 8px" }}
                        title={L("Remove route", "Eliminar ruta")}
                        onClick={() => updateRoutes(routes.filter((_, i) => i !== index))}
                      >
                        <Trash2 size={14} />
                      </button>
                    )}
                  </div>
                  <label className="field" style={{ marginTop: 6 }}>
                    <span>{L("When to pick this route", "Criterio para elegir esta ruta")}</span>
                    <textarea
                      rows={2}
                      placeholder={L("e.g. Billing complaints, refunds, invoices", "Ej: Quejas de facturación, cobros o reembolsos")}
                      value={route.description}
                      onChange={(e) =>
                        updateRoutes(routes.map((r, i) => (i === index ? { ...r, description: e.target.value } : r)))
                      }
                    />
                  </label>
                </div>
              ))}

              {branches}

              <details key={node.id} className="inspector-disclosure">
                <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
                <div className="inspector-advanced-fields">
                  <label className="field">
                    <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
                    <select
                      value={String(cfg.reasoningEffort ?? "low")}
                      onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                    >
                      <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                      <option value="low">{locale === "es" ? "Bajo (Low · recomendado)" : "Low (recommended)"}</option>
                      <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                      <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
                    </select>
                  </label>
                  <label className="field">
                    <span>{L("Input context template", "Contexto enviado al Dispatcher")}</span>
                    <textarea
                      rows={3}
                      value={String(cfg.inputTemplate ?? "{{current_prompt}}")}
                      onChange={(e) => updateNodeConfig(node.id, { inputTemplate: e.target.value })}
                    />
                    <VarInserter
                      onInsert={(tok) =>
                        updateNodeConfig(node.id, {
                          inputTemplate: `${String(cfg.inputTemplate ?? "")}\n${tok}`.trim(),
                        })
                      }
                    />
                  </label>
                </div>
              </details>
            </>
          );
}
