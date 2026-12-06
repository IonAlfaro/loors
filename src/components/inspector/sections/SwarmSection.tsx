import { ChevronRight, Plus, Trash2 } from "lucide-react";


import { WorkerTools } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function SwarmSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, openWorker, setOpenWorker, cfg, node } = ctx;
          const workers = Array.isArray(cfg.workers)
            ? (cfg.workers as import("../../../types/graph").SwarmWorkerSpec[])
            : [];
          const planningMode = String(
            cfg.planningMode ?? (workers.length > 0 ? "manual" : "auto")
          );
          const setWorkers = (next: import("../../../types/graph").SwarmWorkerSpec[]) =>
            updateNodeConfig(node.id, { planningMode: "manual", workers: next });

          const applyPreset = (preset: "engineering" | "research" | "security") => {
            if (preset === "engineering") {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: true,
                maxRounds: 8,
                coordinatorPrompt:
                  "Decompose the engineering objective, assign backend/frontend/qa tasks via swarm_post with @mentions, verify test results, and call swarm_finish with a concise delivery summary.",
                workers: [
                  {
                    id: "backend",
                    name: "Backend",
                    role: "API & Logic",
                    systemPrompt: "Implement backend logic and unit tests. Post concrete results to @coordinator and @qa.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "edit_file", "write_file", "run_cmd"],
                    maxSteps: 10,
                  },
                  {
                    id: "frontend",
                    name: "Frontend",
                    role: "UI & UX",
                    systemPrompt: "Implement UI components and styles cleanly. Coordinate contracts with @backend and report to @coordinator.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "edit_file", "write_file", "run_cmd"],
                    maxSteps: 10,
                  },
                  {
                    id: "qa",
                    name: "QA",
                    role: "Tests & Audit",
                    systemPrompt: "Run builds/tests, inspect git_diff, and report pass or actionable failures to @coordinator.",
                    modelPath: "",
                    tools: ["read_file", "grep_search", "run_cmd", "git_diff"],
                    maxSteps: 8,
                  },
                ],
              });
            } else if (preset === "research") {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: false,
                maxRounds: 6,
                coordinatorPrompt:
                  "Split the research topic into angles, dispatch @researcher-a and @researcher-b in parallel, have @factcheck verify claims, and call swarm_finish with the final report.",
                workers: [
                  {
                    id: "researcher-a",
                    name: "Researcher A",
                    role: "Primary Sources",
                    systemPrompt: "Gather primary sources, official docs, and data with web_search/fetch_url. Post findings to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url", "read_file"],
                    maxSteps: 8,
                  },
                  {
                    id: "researcher-b",
                    name: "Researcher B",
                    role: "Counterpoints & Context",
                    systemPrompt: "Find independent perspectives, benchmarks, and edge cases. Post findings to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url", "read_file"],
                    maxSteps: 8,
                  },
                  {
                    id: "factcheck",
                    name: "Fact-Checker",
                    role: "Verification",
                    systemPrompt: "Cross-check dates, numbers, and URLs from peers. Flag any contradiction to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url"],
                    maxSteps: 6,
                  },
                ],
              });
            } else {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: false,
                maxRounds: 8,
                coordinatorPrompt:
                  "Coordinate a Red/Blue security audit: @auditor finds concrete vulnerabilities, @verifier tries to reproduce or refute each finding, then call swarm_finish with only verified issues.",
                workers: [
                  {
                    id: "auditor",
                    name: "Red Team Auditor",
                    role: "Vulnerability Discovery",
                    systemPrompt: "Audit code for real security flaws with exact file:line evidence and post candidates to @verifier and @coordinator.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "code_symbols"],
                    maxSteps: 10,
                  },
                  {
                    id: "verifier",
                    name: "Blue Team Verifier",
                    role: "Refutation & Remediation",
                    systemPrompt: "Challenge every finding, check existing mitigations, and propose minimal fixes to @coordinator.",
                    modelPath: "",
                    tools: ["read_file", "grep_search", "run_cmd"],
                    maxSteps: 8,
                  },
                ],
              });
            }
          };

          return (
            <>
              <label className="field">
                <span>{L("Team Planning Mode", "Planificación del equipo")}</span>
                <select
                  value={planningMode}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { planningMode: e.target.value })
                  }
                >
                  <option value="auto">
                    {L(
                      "Auto (Planner decides worker count & roles from task + hardware)",
                      "Auto (El Planner decide cuántos workers y tareas según hardware)"
                    )}
                  </option>
                  <option value="manual">
                    {L(
                      "Manual (Fixed roster configured below)",
                      "Manual (Equipo fijo configurado abajo)"
                    )}
                  </option>
                </select>
              </label>

              {planningMode === "auto" && (
                <div className="hw-note">
                  {L(
                    "In Auto mode, the Coordinator analyzes your prompt and your machine's RAM/CPU/VRAM (or Cloud API) to spawn the exact workers or batch subtasks (1 to 200) on the fly, queued safely through the hardware pool.",
                    "En modo Auto, el Coordinador analiza tu tarea y la RAM/CPU/VRAM de tu PC (o Cloud API) para crear los workers o lotes de subtareas exactos sobre la marcha (de 1 a 200), encolándolos de forma segura."
                  )}
                </div>
              )}

              <div className="field">
                <span>{L("Team Presets (switches to Manual)", "Presets de equipo (pasa a Manual)")}</span>
                <div className="swarm-presets-row">
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("engineering")}>
                    {L("Engineering (3)", "Ingeniería (3)")}
                  </button>
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("research")}>
                    {L("Research (3)", "Investigación (3)")}
                  </button>
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("security")}>
                    {L("Security (2)", "Seguridad (2)")}
                  </button>
                </div>
              </div>

              <label className="field">
                <span>{L("Objective Template", "Objetivo del enjambre")}</span>
                <textarea
                  rows={2}
                  value={String(cfg.objectiveTemplate ?? "{{current_prompt}}")}
                  onChange={(e) => updateNodeConfig(node.id, { objectiveTemplate: e.target.value })}
                />
              </label>

              <label className="field">
                <span>{L("Coordinator Instructions", "Instrucciones del Coordinador")}</span>
                <textarea
                  rows={3}
                  value={String(cfg.coordinatorPrompt ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { coordinatorPrompt: e.target.value })}
                />
              </label>

              <details className="inspector-disclosure">
                <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
                <div className="inspector-advanced-fields">
                  <div className="swarm-grid-2">
                    <label className="field">
                      <span>{L("Max Rounds", "Máx. rondas")}</span>
                      <input
                        type="number"
                        min={1}
                        max={30}
                        value={Number(cfg.maxRounds ?? 8)}
                        onChange={(e) =>
                          updateNodeConfig(node.id, { maxRounds: Math.max(1, Number(e.target.value) || 8) })
                        }
                      />
                    </label>
                    <label className="field">
                      <span>{L("Max Parallel (0 = Auto HW)", "Paralelo máx. (0 = Auto HW)")}</span>
                      <input
                        type="number"
                        min={0}
                        max={24}
                        value={Number(cfg.maxConcurrency ?? 0)}
                        onChange={(e) =>
                          updateNodeConfig(node.id, {
                            maxConcurrency: Math.max(0, Math.min(24, Number(e.target.value) || 0)),
                          })
                        }
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
                    <select
                      value={String(cfg.reasoningEffort ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                    >
                      <option value="">{L("Auto (model default)", "Auto (por defecto del modelo)")}</option>
                      <option value="off">{L("Off (no thinking, fast)", "Off (sin thinking, rápido)")}</option>
                      <option value="low">{L("Low", "Bajo (Low)")}</option>
                      <option value="medium">{L("Medium", "Medio (Medium)")}</option>
                      <option value="high">{L("High", "Alto (High)")}</option>
                    </select>
                  </label>

                  <label className="field">
                    <span>{L("Git Worktree Isolation", "Aislamiento con Git Worktrees")}</span>
                    <select
                      value={cfg.useWorktrees ? "true" : "false"}
                      onChange={(e) => updateNodeConfig(node.id, { useWorktrees: e.target.value === "true" })}
                    >
                      <option value="false">
                        {L("No — shared workspace (research / sequential edits)", "No — workspace compartido (investigación / edición ligera)")}
                      </option>
                      <option value="true">
                        {L("Yes — isolated worktree per worker + auto-patch", "Sí — worktree aislado por worker + parche automático")}
                      </option>
                    </select>
                  </label>
                </div>
              </details>

              {planningMode === "manual" && (
                <section className="swarm-worker-section">
                  <div className="swarm-worker-section-head">
                    <h3>{L("Workers", "Workers")} <span>{workers.length}</span></h3>
                    <button type="button" className="btn-secondary" onClick={() => {
                      let suffix = workers.length + 1;
                      while (workers.some((item) => item.id === `worker-${suffix}`)) suffix += 1;
                      setWorkers([...workers, {
                        id: `worker-${suffix}`,
                        name: `Worker ${suffix}`,
                        role: "Specialist",
                        systemPrompt: "Execute assigned tasks and report back to @coordinator.",
                        modelPath: "",
                        tools: ["read_file", "grep_search"],
                        maxSteps: 8,
                      }]);
                      setOpenWorker({ nodeId: node.id, index: workers.length });
                    }}>
                      <Plus size={14} /> {L("Add worker", "Añadir worker")}
                    </button>
                  </div>
                  <div className="swarm-workers-editor">
                    {workers.map((worker, index) => {
                      const expanded = openWorker?.nodeId === node.id && openWorker.index === index;
                      const editorId = `worker-editor-${index}`;
                      const updateWorker = (change: Partial<typeof worker>) => {
                        setWorkers(workers.map((item, i) => i === index ? { ...item, ...change } : item));
                      };
                      return (
                        <div key={index} className="swarm-worker-card">
                          <button
                            type="button"
                            className="swarm-worker-summary"
                            aria-expanded={expanded}
                            aria-controls={editorId}
                            onClick={() => setOpenWorker(expanded ? null : { nodeId: node.id, index })}
                          >
                            <span className="swarm-worker-identity">
                              <strong>{worker.role || worker.name || L("Worker", "Worker")}</strong>
                              <small>@{worker.id}</small>
                            </span>
                            <ChevronRight size={16} />
                          </button>
                          <div id={editorId} hidden={!expanded} className="swarm-worker-fields">
                            {expanded && (
                              <>
                                <div className="swarm-worker-fields-pair">
                                  <label className="field">
                                    <span>{L("Worker ID", "ID del worker")}</span>
                                    <input type="text" value={worker.id} onChange={(event) => updateWorker({ id: event.target.value })} />
                                  </label>
                                  <label className="field">
                                    <span>{L("Role", "Rol")}</span>
                                    <input type="text" value={worker.role} onChange={(event) => updateWorker({
                                      role: event.target.value, name: event.target.value || worker.id,
                                    })} />
                                  </label>
                                </div>
                                <label className="field">
                                  <span>{L("Instructions", "Instrucciones")}</span>
                                  <textarea rows={6} value={worker.systemPrompt} onChange={(event) => updateWorker({ systemPrompt: event.target.value })} />
                                </label>
                                <details className="inspector-disclosure">
                                  <summary>{L("Tools and model", "Herramientas y modelo")}</summary>
                                  <div className="inspector-advanced-fields">
                                    <WorkerTools key={node.id} tools={worker.tools ?? []} label={L("Allowed tools", "Herramientas permitidas")} onChange={(tools) => updateWorker({ tools })} />
                                    <label className="field">
                                      <span>{L("Model override", "Modelo propio")}</span>
                                      <input
                                        type="text"
                                        value={worker.modelPath ?? ""}
                                        placeholder={L("Uses the team model", "Usa el modelo del equipo")}
                                        onChange={(event) => updateWorker({ modelPath: event.target.value })}
                                      />
                                    </label>
                                  </div>
                                </details>
                                <button type="button" className="swarm-worker-remove" onClick={() => {
                                  setWorkers(workers.filter((_, i) => i !== index));
                                  setOpenWorker(null);
                                }}>
                                  <Trash2 size={14} /> {L("Remove worker", "Quitar worker")}
                                </button>
                              </>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </section>
              )}

              <div className="hw-note">
                {L(
                  "Connect a local_model or cloud model to 'model'. Outputs are published to {{swarm_output}}, {{swarm_board}}, and {{agent_output}}.",
                  "Conecta un modelo al puerto 'model'. El resultado se publica en {{swarm_output}}, {{swarm_board}} y {{agent_output}}."
                )}
              </div>
            </>
          );
}
