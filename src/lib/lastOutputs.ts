import { invoke } from "./bridge";
import { buildRunSteps, type StoredRunEvent } from "./runSteps";

const RUNS_LOOKED_AT = 8;
const EVENTS_PER_PAGE = 1000;

/** What a step last produced, as the history keeps it. */
export interface LastOutput {
  output: string;
  /** Cut to the history's preview length: not the whole output. */
  truncated: boolean;
  /** Credential fields were replaced by `***` before it was stored. */
  masked: boolean;
}

/** Whether the stored text is the step's real output, fit to feed a test run. */
export const isComplete = (found: LastOutput) => !found.truncated && !found.masked;

async function runEvents(runId: string) {
  const events: StoredRunEvent[] = [];
  for (let afterSeq = 0; ; ) {
    const page = await invoke<StoredRunEvent[]>("get_run_events", { runId, afterSeq, limit: EVENTS_PER_PAGE });
    events.push(...page);
    if (page.length < EVENTS_PER_PAGE) return events;
    afterSeq = page[page.length - 1].seq;
  }
}

/** The latest output of each step, going back a few runs: a single-step test only has one. */
export async function lastOutputs(workflowName: string): Promise<Map<string, LastOutput>> {
  const runs = await invoke<{ runId: string; workflowName: string }[]>("list_runs", { limit: 200 });
  const found = new Map<string, LastOutput>();
  for (const run of runs.filter((r) => r.workflowName === workflowName).slice(0, RUNS_LOOKED_AT)) {
    // A step visited several times in a run counts with its last visit.
    const ofThisRun = new Map(buildRunSteps(await runEvents(run.runId), []).map((step) => [step.nodeId, step]));
    for (const [nodeId, step] of ofThisRun) {
      if (!step.output || found.has(nodeId)) continue;
      found.set(nodeId, {
        output: step.output,
        truncated: step.truncated,
        masked: /"\*\*\*"/.test(step.output),
      });
    }
  }
  return found;
}
