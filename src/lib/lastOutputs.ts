import { invoke } from "./bridge";
import { buildRunSteps, type StoredRunEvent } from "./runSteps";

const RUNS_LOOKED_AT = 8;

/** The latest output of each step, going back a few runs: a single-step test only has one. */
export async function lastOutputs(workflowName: string): Promise<Map<string, string>> {
  const runs = await invoke<{ runId: string; workflowName: string }[]>("list_runs", { limit: 200 });
  const found = new Map<string, string>();
  for (const run of runs.filter((r) => r.workflowName === workflowName).slice(0, RUNS_LOOKED_AT)) {
    const events = await invoke<StoredRunEvent[]>("get_run_events", { runId: run.runId, afterSeq: 0, limit: 1000 });
    const ofThisRun = new Map(buildRunSteps(events, []).map((step) => [step.nodeId, step.output]));
    for (const [nodeId, output] of ofThisRun) {
      if (output && !found.has(nodeId)) found.set(nodeId, output);
    }
  }
  return found;
}
