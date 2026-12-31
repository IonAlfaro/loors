import { useMemo, useState } from "react";
import { CircleCheck, CircleHelp, CircleX, Clock, FileDiff, FlaskConical, Undo2 } from "lucide-react";
import { Reveal } from "../../lib/motion";
import { summarizeTurn } from "../../lib/turnSummary";
import { formatDuration } from "../chatActivity/toolPresentation";
import { lastTurnMs } from "./turnClock";
import type { WorkCheck } from "../../types/graph";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { tr, type Locale } from "../../translations/translate.ts";

/** What Loors found when it ran the project's check, and the tests the agent changed. */
function CheckResult({ check, locale }: { check: WorkCheck; locale: Locale }) {
  const commands = check.commands.join("\n");
  const Icon = check.status === "passed" ? CircleCheck : check.status === "failed" ? CircleX : CircleHelp;
  const changed = check.changedTests.length;
  return (
    <>
      <span className={`turn-recap-item is-${check.status}`} title={[commands, check.detail].filter(Boolean).join("\n")}>
        <Icon size={13} aria-hidden="true" />
        {check.status === "passed" ? tr(locale, "Checked by Loors") : check.status === "failed" ? tr(locale, "The check fails") : tr(locale, "Not checked")}
        {commands && <code className="turn-recap-command">{check.commands.join(", ")}</code>}
        {(check.attempt ?? 1) > 1 && <span>{tr(locale, "on attempt {attempt}", { attempt: check.attempt ?? 1 })}</span>}
      </span>
      {changed > 0 && (
        <span className="turn-recap-item is-warning" title={check.changedTests.join("\n")}>
          <FlaskConical size={13} aria-hidden="true" />
          {changed === 1 ? tr(locale, "Changed an existing test") : tr(locale, "Changed {changed} existing tests", { changed })}
        </span>
      )}
    </>
  );
}

/** One line under a finished turn: what changed, whether the tests passed and how long it took. */
export function TurnRecap({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, isCurrentRunning, rightPanelOpen, rightPanelTab, handleOpenRightTab, undoEdits } = ctx;
  const summary = useMemo(() => (isCurrentRunning ? null : summarizeTurn(session.messages)), [isCurrentRunning, session.messages]);
  const [asking, setAsking] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const shown = Boolean(summary && (summary.files.length || summary.tests || summary.check));
  const ms = lastTurnMs(session.id);
  const count = summary?.files.length ?? 0;
  const edits = summary?.undoable.length ?? 0;
  return (
    <Reveal open={shown} appear className="reveal--feed">
      {summary && <div className="turn-recap">
        {count > 0 && (
          <span className="turn-recap-item" title={summary.files.join("\n")}>
            <FileDiff size={13} aria-hidden="true" />
            {count} {(count === 1 ? tr(locale, "file") : tr(locale, "files"))}
            <span className="diff-count-badge"><em className="plus">+{summary.added}</em> <em className="minus">−{summary.removed}</em></span>
          </span>
        )}
        {summary.check ? <CheckResult check={summary.check} locale={locale} /> : summary.tests && (
          <span className={`turn-recap-item is-${summary.tests}`}>
            {summary.tests === "passed" ? <CircleCheck size={13} aria-hidden="true" /> : <CircleX size={13} aria-hidden="true" />}
            {summary.tests === "passed" ? (tr(locale, "Tests passed")) : (tr(locale, "Tests failed"))}
          </span>
        )}
        {ms !== undefined && ms >= 1000 && <span className="turn-recap-item tabular-nums"><Clock size={13} aria-hidden="true" />{formatDuration(ms)}</span>}
        {count > 0 && <span className="turn-recap-actions">
          {asking ? (
            <>
              <span>{edits === 1 ? tr(locale, "Undo the edit?") : tr(locale, "Undo all {edits} edits?", { edits })}</span>
              <button type="button" className="micro-action-btn is-danger" disabled={undoing} onClick={async () => {
                setUndoing(true);
                try { await undoEdits(summary.undoable); } finally { setUndoing(false); setAsking(false); }
              }}>{tr(locale, "Yes, undo")}</button>
              <button type="button" className="micro-action-btn" disabled={undoing} onClick={() => setAsking(false)}>{tr(locale, "Cancel")}</button>
            </>
          ) : (
            <>
              <button type="button" className="micro-action-btn" onClick={() => { if (!rightPanelOpen || rightPanelTab !== "diff") void handleOpenRightTab("diff"); }}>
                {tr(locale, "View changes")}
              </button>
              {edits > 0 && <button type="button" className="micro-action-btn" onClick={() => setAsking(true)}><Undo2 size={12} />{tr(locale, "Undo")}</button>}
            </>
          )}
        </span>}
      </div>}
    </Reveal>
  );
}
