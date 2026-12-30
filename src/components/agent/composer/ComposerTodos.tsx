/** The task list the agent keeps, above the message box. */

import { useEffect, useRef } from "react";
import { Check, ChevronRight, Circle, CircleDot, LoaderCircle, X } from "lucide-react";
import { Reveal } from "../../../lib/motion";
import { saveAgentAuxMap } from "../agentHelpers";
import { PlanActions, pendingCheckpointAction } from "../../AgentExecutionCheckpoint";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import { tr } from "../../../translations/translate.ts";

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
  const done = todoItems.filter((i) => i.status === "done").length;
  const allDone = todoItems.length > 0 && done === todoItems.length;
  // A finished list folds by itself after a moment, and a new one opens again; a click overrules both.
  const foldedItself = useRef(false);
  useEffect(() => {
    if (!allDone) {
      if (foldedItself.current && todoItems.length > 0) {
        foldedItself.current = false;
        setTodoCollapsed(false);
      }
      return;
    }
    const timer = setTimeout(() => setTodoCollapsed((folded) => {
      if (!folded) foldedItself.current = true;
      return true;
    }), 1400);
    return () => clearTimeout(timer);
  }, [allDone, todoItems.length, setTodoCollapsed]);
  const now = todoItems.find((i) => i.status === "in_progress");
  return (
    <Reveal open={todoItems.length > 0} appear>
      <div className="agent-aux-card">
        <div className="agent-aux-head">
          <button type="button" className="agent-todo-toggle" aria-expanded={!todoCollapsed} onClick={() => { foldedItself.current = false; setTodoCollapsed((v) => !v); }}>
            <span className={`chev${todoCollapsed ? "" : " is-down"}`}><ChevronRight size={12} /></span>
            <strong>{tr(locale, "Tasks")}</strong>
            <span className="tabular-nums">{done}/{todoItems.length}</span>
            <span className="agent-todo-bar" aria-hidden="true"><span style={{ width: `${(done / Math.max(1, todoItems.length)) * 100}%` }} /></span>
            {todoCollapsed && now && <span key={now.title} className="agent-todo-now truncate-text">{now.title}</span>}
          </button>
          {pending && (
            <PlanActions
              approval={pending.approval}
              locale={locale}
              disabled={!session.modelPath || Boolean(input.trim()) || pendingAttachments.length > 0}
              onContinue={(command) => void sendTurn(command, false, [])}
            />
          )}
          <button
            type="button"
            className="icon-btn"
            title={tr(locale, "Clear checklist")}
            aria-label={tr(locale, "Clear checklist")}
            onClick={() => {
              todosBySession.current.delete(session.id); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
              setTodoItems([]);
            }}
          >
            <X size={12} />
          </button>
        </div>
        <Reveal open={!todoCollapsed} appear>
          <ul className="agent-todo-list">
            {todoItems.map((item, idx) => (
              <li key={`${idx}-${item.title}`} className={`is-${item.status}`}>
                <span key={item.status} className="agent-todo-mark" aria-hidden="true">
                  {item.status === "done" ? <Check size={12} />
                    : item.status === "failed" ? <X size={12} />
                    : item.status === "in_progress" ? (isCurrentRunning ? <LoaderCircle size={12} className="spin" /> : <CircleDot size={12} />)
                    : <Circle size={10} />}
                </span>
                <span>{item.title}</span>
              </li>
            ))}
          </ul>
        </Reveal>
      </div>
    </Reveal>
  );
}
