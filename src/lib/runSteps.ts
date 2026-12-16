/** One row of `get_run_events`; `event` is the engine event as stored (snake_case). */
export interface StoredRunEvent {
  seq: number;
  tsMs: number;
  kind: string;
  nodeId: string | null;
  event: Record<string, unknown> | null;
}

export interface UsageRow {
  nodeId: string;
  promptTokens: number;
  completionTokens: number;
  costMicrousd: number;
}

export interface RunStep {
  nodeId: string;
  step: number;
  status: string;
  outPort: string | null;
  output: string;
  truncated: boolean;
  durationMs: number | null;
  tokens: number;
  costUsd: number;
}

/**
 * The steps a run executed, in order. Usage is stored per node, not per visit, so a node visited
 * several times shows its total on the last visit only.
 */
export function buildRunSteps(events: StoredRunEvent[], usage: UsageRow[]): RunStep[] {
  const started = new Map<string, number>();
  const steps: RunStep[] = [];
  for (const { kind, nodeId, tsMs, event } of events) {
    if (!nodeId || !event) continue;
    if (kind === "node_status" && event.status === "running") {
      if (!started.has(nodeId)) started.set(nodeId, tsMs);
    } else if (kind === "node_result") {
      const from = started.get(nodeId);
      started.delete(nodeId);
      steps.push({
        nodeId,
        step: Number(event.step ?? steps.length + 1),
        status: String(event.status ?? ""),
        outPort: typeof event.out_port === "string" ? event.out_port : null,
        output: typeof event.value_preview === "string" ? event.value_preview : "",
        truncated: Boolean(event.value_truncated),
        durationMs: from === undefined ? null : tsMs - from,
        tokens: 0,
        costUsd: 0,
      });
    }
  }
  for (const row of usage) {
    const last = [...steps].reverse().find((step) => step.nodeId === row.nodeId);
    if (!last) continue;
    last.tokens += row.promptTokens + row.completionTokens;
    last.costUsd += row.costMicrousd / 1e6;
  }
  return steps;
}

/** Usage of nodes with no step of their own, such as those inside Parallel Map attempts. */
export function usageOutsideSteps(steps: RunStep[], usage: UsageRow[]) {
  const listed = new Set(steps.map((step) => step.nodeId));
  return usage.filter((row) => !listed.has(row.nodeId));
}
