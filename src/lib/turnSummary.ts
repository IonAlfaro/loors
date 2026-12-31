import type { AgentChatMessage, WorkCheck } from "../types/graph/agent.ts";

export interface TurnSummary {
  files: string[];
  added: number;
  removed: number;
  /** Edits that can still be undone, newest first. */
  undoable: { messageId: string; callId: string }[];
  /** How the last test run ended, or null when none says something about the final files. */
  tests: "passed" | "failed" | null;
  /** What Loors checked by itself, which says more than the runs of the agent. */
  check: WorkCheck | null;
}

/** The backend can only put back what these wrote. */
const UNDOABLE = new Set(["edit_file", "write_file", "delete_file"]);

const TEST_RUNNER = /(?:^|\s)(?:(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?test\b|npx\s+(?:vitest|jest|playwright\s+test)\b|(?:vitest|jest|pytest|phpunit|rspec|ctest)\b|python3?\s+-m\s+(?:pytest|unittest)\b|cargo\s+(?:test|nextest)\b|go\s+test\b|dotnet\s+test\b|(?:mvn|gradle|\.\/gradlew|make)\s+(?:\S+\s+)*(?:test|check)\b|node\s+--test\b)/;

/** Whether the command's exit code is that of its tests: nothing after them may replace it. */
export function isTestCommand(command: string): boolean {
  if (/\|\||[|;\n]|&\s*$/.test(command)) return false;
  return TEST_RUNNER.test(command.split("&&").pop() ?? "");
}

/** What the last turn left behind, read from its own tool calls. */
export function summarizeTurn(messages: AgentChatMessage[]): TurnSummary {
  let start = messages.length;
  while (start > 0 && messages[start - 1].role !== "user") start--;
  const files = new Map<string, true>();
  const summary: TurnSummary = { files: [], added: 0, removed: 0, undoable: [], tests: null, check: null };
  let undone = false;
  for (const message of messages.slice(start)) {
    summary.check = message.check ?? null;
    for (const call of message.toolCalls) {
      const edited = Boolean(call.filePath) && (call.addedLines > 0 || call.removedLines > 0 || Boolean(call.diffPreview));
      if (edited && call.status === "success" && !call.undone) {
        files.set(call.filePath!, true);
        summary.added += call.addedLines;
        summary.removed += call.removedLines;
        if (UNDOABLE.has(call.name)) summary.undoable.unshift({ messageId: message.id, callId: call.id });
        summary.tests = null;
      } else if (edited && call.undone) {
        undone = true;
        summary.tests = null;
      } else if (call.name === "run_cmd" && typeof call.exitCode === "number") {
        let command = "";
        try { command = String((JSON.parse(call.argsJson) as { command?: unknown }).command ?? ""); } catch { /* not a command we can read */ }
        if (isTestCommand(command)) summary.tests = call.exitCode === 0 ? "passed" : "failed";
      }
    }
  }
  summary.files = [...files.keys()];
  // It was about files that are no longer like that.
  if (undone) summary.check = null;
  return summary;
}
