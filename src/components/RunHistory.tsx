import { useCallback, useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { invoke } from "../lib/bridge";
import { formatDuration } from "../lib/formatDuration";
import { useGraphStore } from "../store/useGraphStore";
import { buildRunSteps, usageOutsideSteps, type RunStep, type StoredRunEvent, type UsageRow } from "../lib/runSteps";

interface RunRow {
  runId: string;
  workflowName: string;
  status: string;
  startedAtMs: number;
  finishedAtMs: number | null;
  summary: string;
}

interface RunUsage {
  promptTokens: number;
  completionTokens: number;
  costUsd: number;
  breakdown: UsageRow[];
}

const PAGE = 1000;
const MAX_PAGES = 20;

async function allEvents(runId: string) {
  const events: StoredRunEvent[] = [];
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const batch = await invoke<StoredRunEvent[]>("get_run_events", {
      runId, afterSeq: events[events.length - 1]?.seq ?? 0, limit: PAGE,
    });
    events.push(...batch);
    if (batch.length < PAGE) break;
  }
  return events;
}

/** Earlier runs of the open workflow, with what each step received, produced and cost. */
export function RunHistory({ onFocusNode }: { onFocusNode: (id: string) => void }) {
  const locale = useGraphStore((s) => s.locale);
  const workflowName = useGraphStore((s) => s.workflowName);
  const nodes = useGraphStore((s) => s.nodes);
  const runStatus = useGraphStore((s) => s.runStatus);
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [runs, setRuns] = useState<RunRow[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [steps, setSteps] = useState<RunStep[] | null>(null);
  const [usage, setUsage] = useState<RunUsage | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const all = await invoke<RunRow[]>("list_runs", { limit: 200 });
      setRuns(all.filter((run) => run.workflowName === workflowName));
      setError(null);
    } catch (err) {
      setError(String(err instanceof Error ? err.message : err));
    }
  }, [workflowName]);

  // Reloads when a run starts or ends.
  useEffect(() => {
    void refresh();
  }, [refresh, runStatus]);

  useEffect(() => {
    setSelected(null);
  }, [workflowName]);

  useEffect(() => {
    setSteps(null);
    setUsage(null);
    if (!selected) return;
    let current = true;
    Promise.all([allEvents(selected), invoke<RunUsage>("get_run_usage", { runId: selected })])
      .then(([events, runUsage]) => {
        if (!current) return;
        setUsage(runUsage);
        setSteps(buildRunSteps(events, runUsage.breakdown));
      })
      .catch((err) => current && setError(String(err instanceof Error ? err.message : err)));
    return () => { current = false; };
  }, [selected]);

  const titleOf = (id: string) => nodes.find((node) => node.id === id)?.data.title ?? id;
  const cost = (usd: number) => (usd > 0 ? ` · $${usd.toFixed(4)}` : "");

  return (
    <div className="run-history">
      <div className="run-history-list">
        <button type="button" className="btn-secondary" onClick={() => void refresh()}>
          <RefreshCw size={12} /> {L("Refresh", "Actualizar")}
        </button>
        {error && <div className="hw-error">{error}</div>}
        {runs?.length === 0 && <div className="hw-note">{L("This workflow has no runs yet.", "Este flujo aún no tiene ejecuciones.")}</div>}
        {runs?.map((run) => (
          <button
            type="button"
            key={run.runId}
            className={`run-history-item is-${run.status} ${run.runId === selected ? "active" : ""}`}
            onClick={() => setSelected(run.runId)}
          >
            <span>{new Date(run.startedAtMs).toLocaleString(locale)}</span>
            <small>
              {run.status}
              {run.finishedAtMs !== null && ` · ${formatDuration(run.finishedAtMs - run.startedAtMs)}`}
            </small>
          </button>
        ))}
      </div>
      <div className="run-history-detail">
        {!selected && <div className="hw-note">{L("Pick a run to see its steps.", "Elige una ejecución para ver sus pasos.")}</div>}
        {selected && !steps && !error && <div className="hw-note">{L("Loading…", "Cargando…")}</div>}
        {usage && (
          <div className="run-history-total">
            {L("Tokens", "Tokens")}: {usage.promptTokens} → {usage.completionTokens}{cost(usage.costUsd)}
          </div>
        )}
        {steps && usage && usageOutsideSteps(steps, usage.breakdown).map((row, index) => (
          <div key={`${row.nodeId}-${index}`} className="run-history-total">
            {titleOf(row.nodeId)} ({L("inside parallel attempts or sub-steps", "dentro de intentos paralelos o subpasos")}):
            {" "}{row.promptTokens + row.completionTokens} tok{cost(row.costMicrousd / 1e6)}
          </div>
        ))}
        {steps?.map((step, index) => (
          <details key={`${step.nodeId}-${step.step}`} className={`run-history-step is-${step.status}`}>
            <summary>
              <span>{step.step}. {titleOf(step.nodeId)}</span>
              <small>
                {step.status}{step.outPort ? ` → ${step.outPort}` : ""}
                {step.durationMs !== null && ` · ${formatDuration(step.durationMs)}`}
                {step.tokens > 0 && ` · ${step.tokens} tok`}{cost(step.costUsd)}
              </small>
            </summary>
            <button type="button" className="btn-secondary" onClick={() => onFocusNode(step.nodeId)}>
              {L("Show node", "Ver nodo")}
            </button>
            {index > 0 && steps[index - 1].output && (
              <>
                <h5>{L("Previous step's output", "Salida del paso anterior")} ({titleOf(steps[index - 1].nodeId)})</h5>
                <pre>{steps[index - 1].output}</pre>
              </>
            )}
            <h5>{L("Output", "Salida")}</h5>
            <pre>{step.output || L("(none recorded)", "(sin registro)")}</pre>
            {step.truncated && <small>{L("Shortened.", "Recortada.")}</small>}
          </details>
        ))}
      </div>
    </div>
  );
}
