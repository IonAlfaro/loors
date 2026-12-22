import { useMemo, useState } from "react";
import { CircleCheck, CircleX, Clock, FileDiff, Undo2 } from "lucide-react";
import { Reveal } from "../../lib/motion";
import { summarizeTurn } from "../../lib/turnSummary";
import { formatDuration } from "../chatActivity/toolPresentation";
import { lastTurnMs } from "./turnClock";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

/** One line under a finished turn: what changed, whether the tests passed and how long it took. */
export function TurnRecap({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, isCurrentRunning, rightPanelOpen, rightPanelTab, handleOpenRightTab, undoEdits } = ctx;
  const es = locale === "es";
  const summary = useMemo(() => (isCurrentRunning ? null : summarizeTurn(session.messages)), [isCurrentRunning, session.messages]);
  const [asking, setAsking] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const shown = Boolean(summary && (summary.files.length || summary.tests));
  const ms = lastTurnMs(session.id);
  const count = summary?.files.length ?? 0;
  const edits = summary?.undoable.length ?? 0;
  return (
    <Reveal open={shown} appear className="reveal--feed">
      {summary && <div className="turn-recap">
        {count > 0 && (
          <span className="turn-recap-item" title={summary.files.join("\n")}>
            <FileDiff size={13} aria-hidden="true" />
            {count} {es ? (count === 1 ? "archivo" : "archivos") : (count === 1 ? "file" : "files")}
            <span className="diff-count-badge"><em className="plus">+{summary.added}</em> <em className="minus">−{summary.removed}</em></span>
          </span>
        )}
        {summary.tests && (
          <span className={`turn-recap-item is-${summary.tests}`}>
            {summary.tests === "passed" ? <CircleCheck size={13} aria-hidden="true" /> : <CircleX size={13} aria-hidden="true" />}
            {summary.tests === "passed" ? (es ? "Tests en verde" : "Tests passed") : (es ? "Tests con fallos" : "Tests failed")}
          </span>
        )}
        {ms !== undefined && ms >= 1000 && <span className="turn-recap-item tabular-nums"><Clock size={13} aria-hidden="true" />{formatDuration(ms)}</span>}
        {count > 0 && <span className="turn-recap-actions">
          {asking ? (
            <>
              <span>{es ? `¿Deshacer ${edits === 1 ? "la edición" : `las ${edits} ediciones`}?` : `Undo ${edits === 1 ? "the edit" : `all ${edits} edits`}?`}</span>
              <button type="button" className="micro-action-btn is-danger" disabled={undoing} onClick={async () => {
                setUndoing(true);
                try { await undoEdits(summary.undoable); } finally { setUndoing(false); setAsking(false); }
              }}>{es ? "Sí, deshacer" : "Yes, undo"}</button>
              <button type="button" className="micro-action-btn" disabled={undoing} onClick={() => setAsking(false)}>{es ? "Cancelar" : "Cancel"}</button>
            </>
          ) : (
            <>
              <button type="button" className="micro-action-btn" onClick={() => { if (!rightPanelOpen || rightPanelTab !== "diff") void handleOpenRightTab("diff"); }}>
                {es ? "Ver cambios" : "View changes"}
              </button>
              {edits > 0 && <button type="button" className="micro-action-btn" onClick={() => setAsking(true)}><Undo2 size={12} />{es ? "Deshacer" : "Undo"}</button>}
            </>
          )}
        </span>}
      </div>}
    </Reveal>
  );
}
