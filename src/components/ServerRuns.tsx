import { useCallback, useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { useI18n } from "../i18n";
import { formatDuration } from "../lib/formatDuration";
import { buildRunSteps, type RunStep, type StoredRunEvent } from "../lib/runSteps";
import { serverCall } from "./serverCall";

interface RunRow {
  runId: string;
  workflowName: string;
  status: string;
  startedAtMs: number;
  finishedAtMs: number | null;
  summary: string;
}

function ServerRun({ serverId, run, titles }: { serverId: string; run: RunRow; titles: Record<string, string> }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [steps, setSteps] = useState<RunStep[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = (open: boolean) => {
    if (!open || steps) return;
    serverCall<StoredRunEvent[]>(serverId, "get_run_events", { runId: run.runId, afterSeq: 0, limit: 1000 })
      .then((events) => setSteps(buildRunSteps(events, [])))
      .catch((err) => setError(String(err)));
  };

  return (
    <details className={`run-history-step is-${run.status}`} onToggle={(e) => load(e.currentTarget.open)}>
      <summary>
        <span>{new Date(run.startedAtMs).toLocaleString(locale)}</span>
        <small>
          {run.status}
          {run.finishedAtMs !== null && ` · ${formatDuration(run.finishedAtMs - run.startedAtMs)}`}
        </small>
      </summary>
      {run.summary && <p className="mcp-settings-note">{run.summary}</p>}
      {error && <p className="mcp-settings-error">{error}</p>}
      {steps?.map((step) => (
        <div key={`${step.nodeId}-${step.step}`}>
          <h5>{step.step}. {titles[step.nodeId] ?? step.nodeId} · {step.status}</h5>
          <pre>{step.output || L("(none recorded)", "(sin registro)")}</pre>
        </div>
      ))}
    </details>
  );
}

/** The latest runs of a published workflow, read from the server that ran them. */
export function ServerRuns({ serverId, workflowName, titles }: { serverId: string; workflowName: string; titles: Record<string, string> }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [runs, setRuns] = useState<RunRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(
    () =>
      serverCall<RunRow[]>(serverId, "list_runs", { limit: 200 })
        .then((all) => { setRuns(all.filter((r) => r.workflowName === workflowName).slice(0, 20)); setError(null); })
        .catch((err) => setError(String(err))),
    [serverId, workflowName],
  );
  useEffect(() => { void refresh(); }, [refresh]);

  return (
    <div className="server-runs">
      <button type="button" className="btn-secondary" onClick={() => void refresh()}>
        <RefreshCw size={12} /> {L("Refresh", "Actualizar")}
      </button>
      {error && <p className="mcp-settings-error">{error}</p>}
      {runs?.length === 0 && <p className="mcp-settings-note">{L("No runs yet.", "Todavía no se ha ejecutado.")}</p>}
      {runs?.map((run) => <ServerRun key={run.runId} serverId={serverId} run={run} titles={titles} />)}
    </div>
  );
}
