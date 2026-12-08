import { X } from "lucide-react";
import { saveAgentAuxMap } from "../agentHelpers";
import { pendingCheckpointAction } from "../../AgentExecutionCheckpoint";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function ComposerTodos({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    todoItems,
    setTodoItems,
    todoCollapsed,
    setTodoCollapsed,
    session,
    todosBySession,
    isCurrentRunning,
    sendTurn,
    input,
    pendingAttachments,
    locale,
  } = ctx;
  // A saved plan that can continue gets its Resume/Approve button here, so one panel is enough.
  const pending = isCurrentRunning ? null : pendingCheckpointAction(session.executionCheckpoint, session.workspace);
  return (
    <>
            {todoItems.length > 0 && (
              <div
                style={{
                  marginBottom: 8,
                  padding: "8px 12px",
                  borderRadius: 10,
                  background: "var(--bg-surface-1)",
                  border: "1px solid var(--border-subtle)",
                  fontSize: 12,
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    cursor: "pointer",
                  }}
                  onClick={() => setTodoCollapsed((v) => !v)}
                >
                  <strong style={{ fontSize: 11.5, color: "var(--text-primary)" }}>
                    Tasks ({todoItems.filter((i) => i.status === "done").length}/{todoItems.length})
                  </strong>
                  <div className="u-row-6 u-items-center">
                    {pending && (
                      <button
                        type="button"
                        className="composer-env-pill"
                        disabled={!session.modelPath || Boolean(input.trim()) || pendingAttachments.length > 0}
                        onClick={(e) => {
                          e.stopPropagation();
                          void sendTurn(pending.command, false, []);
                        }}
                      >
                        {pending.approval
                          ? (locale === "es" ? "Aprobar y ejecutar" : "Approve and run")
                          : (locale === "es" ? "Reanudar" : "Resume")}
                      </button>
                    )}
                    <button
                      type="button"
                      className="icon-btn"
                      style={{ width: 20, height: 20 }}
                      title="Clear checklist"
                      onClick={(e) => {
                        e.stopPropagation();
                        todosBySession.current.delete(session.id); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
                        setTodoItems([]);
                      }}
                    >
                      <X size={12} />
                    </button>
                  </div>
                </div>
                {!todoCollapsed && (
                  <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 6 }}>
                    {todoItems.map((item, idx) => {
                      const done = item.status === "done";
                      const active = item.status === "in_progress";
                      const failed = item.status === "failed";
                      return (
                        <div
                          key={`${idx}-${item.title}`}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 7,
                            color: done
                              ? "var(--text-muted)"
                              : failed
                                ? "var(--danger)"
                                : active
                                  ? "var(--text-primary)"
                                  : "var(--text-secondary)",
                            textDecoration: done ? "line-through" : "none",
                          }}
                        >
                          <span
                            style={{
                              width: 14,
                              display: "inline-flex",
                              justifyContent: "center",
                              color: done
                                ? "var(--success)"
                                : active
                                  ? "var(--accent-fg)"
                                  : failed
                                    ? "var(--danger)"
                                    : "var(--text-muted)",
                              fontWeight: 700,
                            }}
                          >
                            {done ? "✓" : active ? "●" : failed ? "✕" : "○"}
                          </span>
                          <span>{item.title}</span>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
    </>
  );
}
