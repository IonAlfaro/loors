import { Check, CircleDot, LoaderCircle, X } from "lucide-react";
import { Reveal } from "../../../lib/motion";
import { getToolPresentation } from "../../chatActivity/toolPresentation";
import { tr, type Locale } from "../../../translations/translate.ts";
import type { AgentWorker } from "../../../types/graph";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

function status(worker: AgentWorker, locale: Locale): string {
  if (worker.state === "failed") return worker.note || tr(locale, "It could not do its work");
  if (worker.state === "taken") return tr(locale, "Its changes are in the project");
  if (worker.state === "working") {
    return worker.tool
      ? `${getToolPresentation(worker.tool, true, locale).verb} ${worker.note}`
      : tr(locale, "Working in its own copy of the project");
  }
  if (!worker.files) return worker.note || tr(locale, "It changed no files");
  const files = worker.files === 1
    ? tr(locale, "1 file that is not in the project yet")
    : tr(locale, "{n} files that are not in the project yet", { n: worker.files });
  if (worker.check === "passed") return `${files} · ${tr(locale, "check passed")}`;
  return worker.check === "failed" ? `${files} · ${tr(locale, "check failed")}` : files;
}

const MARKS = {
  working: <LoaderCircle size={12} className="spin" />,
  finished: <CircleDot size={12} />,
  taken: <Check size={12} />,
  failed: <X size={12} />,
};
/** The same looks as the tasks of the list below. */
const LOOKS = { working: "in_progress", finished: "pending", taken: "done", failed: "failed" };

/** The agents that work at the same time in copies of the project. */
export function WorkerList({ workers, locale }: { workers: AgentWorker[]; locale: Locale }) {
  return (
    <Reveal open={workers.length > 0} appear>
      <div className="agent-aux-card agent-workers" role="status">
        <strong>{tr(locale, "Workers")}</strong>
        <ul className="agent-todo-list">
          {workers.map((worker) => (
            <li key={worker.id} className={`is-${LOOKS[worker.state]}`}>
              <span className="agent-todo-mark" aria-hidden="true">{MARKS[worker.state]}</span>
              <span>{worker.name}</span>
              <span className="muted truncate-text" title={status(worker, locale)}>{status(worker, locale)}</span>
            </li>
          ))}
        </ul>
      </div>
    </Reveal>
  );
}

export function ComposerWorkers({ ctx }: { ctx: AgentWorkspaceCtx }) {
  return <WorkerList workers={ctx.workers[ctx.session.id] ?? []} locale={ctx.locale} />;
}
