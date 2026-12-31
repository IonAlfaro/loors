import { useSyncExternalStore } from "react";

/** What a running command has printed lately, per call. Outside React state so that only its row draws. */
const outputs = new Map<string, string>();
const listeners = new Set<() => void>();

/** Terminal text as lines to read: no colour codes, and a progress bar redrawn in place once. */
export function readableTail(raw: string, lines = 4): string {
  return raw
    // eslint-disable-next-line no-control-regex -- terminal colour codes start with the escape character
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b./g, "")
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => line.replace(/\r+$/, "").split("\r").pop() ?? "")
    .filter((line) => line.trim())
    .slice(-lines)
    .join("\n");
}

export function setLiveOutput(callId: string, raw: string) {
  outputs.set(callId, readableTail(raw));
  for (const listener of listeners) listener();
}

export function clearLiveOutput(callId: string) {
  if (outputs.delete(callId)) for (const listener of listeners) listener();
}

export function useLiveOutput(callId: string): string {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => outputs.get(callId) ?? "",
  );
}
