/** Inspector section of the agent node. */

import { ChevronRight, Plus } from "lucide-react";
import type { ReactNode } from "react";


import { VarInserter, TOOL_GROUPS, WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";
import { NodeEffortField } from "../NodeEffortField";
import { tr } from "../../../translations/translate.ts";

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
  const { locale, L, updateNodeConfig, attachResourceToNode, cfg, toggleTool, node, connectedModel } = ctx;
          return (
          <>
            <label className="field">
              <span>{L("System Prompt")}</span>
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
            <NodeEffortField
              value={String(cfg.reasoningEffort ?? "")}
              modelPath={String(connectedModel?.data.config.modelPath ?? "")}
              onChange={(next) => updateNodeConfig(node.id, { reasoningEffort: next })}
              L={L}
            />
            <Group title={L("Tools")} hint={Array.isArray(cfg.tools) ? String(cfg.tools.length) : "0"}>
            <div className="field">
              <span>{tr(locale, "Enabled tools")}</span>
              <div className="tool-groups">
                {TOOL_GROUPS.map((group) => (
                  <div key={group.title} className="tool-group">
                    <div className="tool-group-title">
                      {L(group.title)}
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
            {Array.isArray(cfg.tools) && cfg.tools.includes("browser_action") && (
              <>
                <label className="check-inline">
                  <input
                    type="checkbox"
                    checked={cfg.allowLocalPages === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowLocalPages: e.target.checked })}
                  />
                  <span>{L("The browser may open pages of this computer")}</span>
                </label>
                <div className="field"><small>{L("For an agent that tries out a program it builds, for example at localhost:3000. It could also open other local pages you have running.")}</small></div>
              </>
            )}
            </Group>
            <Group title={L("Resources")}>
            <div className="field">
              <span>{L("Add resources")}</span>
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
            <Group title={L("Advanced")}>
            <label className="field">
              <span>{L("Message to the agent (optional)")}</span>
              <textarea
                rows={4}
                placeholder="{{current_prompt}}"
                value={String(cfg.promptTemplate ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { promptTemplate: e.target.value })}
              />
              <small>{L("Empty = the task, or the feedback of the last Repeat Until. Set it to give the agent only the context it needs.")}</small>
            </label>
            <label className="field">
              <span>{L("Retries if the model fails")}</span>
              <input
                type="number"
                min={0}
                max={20}
                value={Number(cfg.retries ?? 0)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { retries: Math.min(20, Math.max(0, Number(e.target.value))) })
                }
              />
              <small>{L("Starts the step again, waiting longer each time, when the connection drops, the server is busy or the answer is empty.")}</small>
            </label>
            <label className="field">
              <span>
                {tr(locale, "Image to inspect (optional, VLM)")}
              </span>
              <input
                type="text"
                placeholder={tr(locale, "e.g. .loors/screenshot.png")}
                value={String(cfg.imagePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { imagePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Max tool steps per iteration (0 = Auto)")}</span>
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
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            </Group>
          </>
          );
}
