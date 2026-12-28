import { beforeEach, expect, test, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({ ...(await original<object>()), invoke }));

import { freeNodeId } from "../../src/components/CustomNodeModal";
import { useStudioHandlers } from "../../src/app/studio/studioHandlers";
import type { StudioCore } from "../../src/app/studio/studioCore";
import { useGraphStore } from "../../src/store/useGraphStore";

function handlers() {
  const state = useGraphStore.getState();
  const core = {
    ...state,
    locale: "en",
    saveQueue: { current: Promise.resolve() },
    closeInProgress: { current: false },
  } as unknown as StudioCore;
  return renderHook(() => useStudioHandlers(core)).result.current;
}

beforeEach(() => {
  invoke.mockReset();
  useGraphStore.getState().createHarnessTab();
});

test("a new workflow edited while it is saved keeps the file it was given", async () => {
  const tabId = useGraphStore.getState().activeHarnessTabId;
  const name = useGraphStore.getState().workflowName;
  invoke.mockImplementationOnce(async () => {
    useGraphStore.setState({ nodes: [...useGraphStore.getState().nodes], dirty: true });
    return "path";
  });
  const { saveHarness } = handlers();
  await act(async () => { expect(await saveHarness(tabId)).toBe(false); });
  expect(useGraphStore.getState()).toMatchObject({ savedLibraryName: name, dirty: true });

  invoke.mockResolvedValue("path");
  await act(async () => { expect(await saveHarness(tabId)).toEqual({ name, path: "path" }); });
  expect(invoke.mock.calls.map(([, args]) => args.createOnly)).toEqual([true, false]);
  expect(useGraphStore.getState().dirty).toBe(false);
});

test("a new custom node does not take the id of another", () => {
  expect(freeNodeId("lint", [])).toBe("lint");
  expect(freeNodeId("lint", ["lint", "lint-2"])).toBe("lint-3");
});
