import { afterEach, expect, test, vi } from "vitest";
import { renderHook } from "@testing-library/react";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", () => ({ invoke }));

import { useTriggerProblems } from "../../src/app/studio/useTriggerProblems";

const status = (lastError: string | null) => ({ services: [{ id: "s", workflowName: "Mail", running: true, lastError }] });

afterEach(() => { vi.useRealTimers(); });

test("a trigger that stops receiving is told once, and again if it fails after recovering", async () => {
  vi.useFakeTimers();
  invoke.mockResolvedValue(status("bad password"));
  const report = vi.fn();
  const { unmount } = renderHook(() => useTriggerProblems(true, report));
  await vi.advanceTimersByTimeAsync(31000);
  expect(report).toHaveBeenCalledTimes(1);
  expect(report).toHaveBeenCalledWith("Mail", "bad password");

  invoke.mockResolvedValue(status(null));
  await vi.advanceTimersByTimeAsync(15000);
  invoke.mockResolvedValue(status("bad password"));
  await vi.advanceTimersByTimeAsync(15000);
  expect(report).toHaveBeenCalledTimes(2);
  unmount();
});

test("nothing is asked while no trigger is on", async () => {
  vi.useFakeTimers();
  invoke.mockClear();
  renderHook(() => useTriggerProblems(false, vi.fn()));
  await vi.advanceTimersByTimeAsync(31000);
  expect(invoke).not.toHaveBeenCalled();
});
