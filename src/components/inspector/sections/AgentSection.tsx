import { ChevronRight, Plus } from "lucide-react";
import type { ReactNode } from "react";


import { VarInserter, TOOL_GROUPS, TOOL_PRESETS, WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

/** Collapsible group: the prompt stays in view, the long lists fold away. */
function Group({ title, hint, defaultOpen = false, children }: { title: string; hint?: string; defaultOpen?: boolean; children: ReactNode }) {
  return (
    <details className="insp-group" open={defaultOpen}>
      <summary>
        <ChevronRight size={14} className="insp-group-chev" aria-hidden="true" />
        <span className="insp-group-title">{title}</span>
        {hint && <span className="insp-group-hint">{hint}</span>}
      </summary>
      <div className="insp-group-body">{children}</div>
    </details>
  );
}

export function AgentSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, attachResourceToNode, cfg, toggleTool, node } = ctx;
          return (
          <>
            <label className="field">
              <span>System Prompt</span>
              <textarea
                rows={5}
                value={String(cfg.systemPrompt ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { systemPrompt: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    systemPrompt: `${String(cfg.systemPrompt ?? "")} ${tok}`.trim(),
                  })
                }
              />
            </label>
            <Group title={L("Tools", "Herramientas")} hint={Array.isArray(cfg.tools) ? String(cfg.tools.length) : "0"}>
            <div className="field">
              <span>{locale === "es" ? "Presets de herramientas" : "Tool presets"}</span>
              <div className="tool-chips">
                {Object.entries(TOOL_PRESETS).map(([presetName, presetTools]) => (
                  <button
                    key={presetName}
                    type="button"
                    className="btn-mini"
                    onClick={() =>
                      updateNodeConfig(node.id, { tools: presetTools })
                    }
                  >
                    {presetName}
                  </button>
                ))}
              </div>
            </div>
            <div className="field">
              <span>{locale === "es" ? "Herramientas habilitadas" : "Enabled tools"}</span>
              <div className="tool-groups">
                {TOOL_GROUPS.map((group) => (
                  <div key={group.titleEn} className="tool-group">
                    <div className="tool-group-title">
                      {locale === "es" ? group.titleEs : group.titleEn}
                    </div>
                    <div className="tool-chips">
                      {group.tools.map((tool) => {
                        const active =
                          Array.isArray(cfg.tools) &&
                          cfg.tools.includes(tool.id);
                        return (
                          <button
                            key={tool.id}
                            type="button"
                            className={`chip ${active ? "active" : ""}`}
                            onClick={() => toggleTool(tool.id)}
                          >
                            {tool.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ))}
              </div>
            </div>
            </Group>
            <Group title={L("Resources", "Recursos")}>
            <div className="field">
              <span>{L("Add resources", "Añadir recursos")}</span>
              <div className="tool-chips">
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "skill")}
                >
                  <Plus size={12} /> Skill
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "mcp_server")}
                >
                  <Plus size={12} /> MCP
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "knowledge_rag")}
                >
                  <Plus size={12} /> RAG
                </button>
              </div>
            </div>
            </Group>
            <Group title={L("Advanced", "Avanzado")}>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Imagen a inspeccionar (opcional, VLM)"
                  : "Image to inspect (optional, VLM)"}
              </span>
              <input
                type="text"
                placeholder={locale === "es" ? "Ej: .loors/screenshot.png" : "e.g. .loors/screenshot.png"}
                value={String(cfg.imagePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { imagePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Max tool steps per iteration (0 = Auto)", "Max tool steps por iteración (0 = Auto, el LLM decide)")}</span>
              <div className="u-row-6 u-items-center">
                <input
                  type="number"
                  min="0"
                  max="200"
                  className="u-flex-1"
                  value={Number(cfg.maxSteps ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxSteps: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 0 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 0 })}
                >
                  Auto
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 12 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 12 })}
                >
                  12
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 25 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 25 })}
                >
                  25
                </button>
              </div>
            </label>
            <label className="field">
              <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
              <select
                value={String(cfg.reasoningEffort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { reasoningEffort: e.target.value })
                }
              >
                <option value="">{locale === "es" ? "Auto (por defecto del modelo)" : "Auto (model default)"}</option>
                <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                <option value="low">{locale === "es" ? "Bajo (Low)" : "Low"}</option>
                <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
              </select>
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            </Group>
          </>
          );
}
