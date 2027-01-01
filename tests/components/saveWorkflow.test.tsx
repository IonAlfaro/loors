import { beforeEach, expect, test, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({ ...(await original<object>()), invoke }));

import { freeName } from "../../src/lib/freeName";
import { getHarnessReadiness } from "../../src/lib/harnessReadiness";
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

test("a new name does not repeat one in use", () => {
  expect(freeName("lint", [])).toBe("lint");
  expect(freeName("lint", ["Lint", "lint-2"])).toBe("lint-3");
});

test("a workflow with spaces links to the same name the library lists", async () => {
  const tabId = useGraphStore.getState().activeHarnessTabId;
  useGraphStore.getState().setWorkflowName("Field observations");
  invoke.mockResolvedValue("C:\\workflows\\Field-observations.loors.json");
  const { saveHarness } = handlers();
  await act(async () => {
    expect(await saveHarness(tabId)).toMatchObject({ name: "Field-observations" });
  });
  expect(useGraphStore.getState().savedLibraryName).toBe("Field-observations");
  expect(useGraphStore.getState().workflowName).toBe("Field observations");
});

test("new workflows take a name that is neither open nor in the library", () => {
  const store = useGraphStore.getState;
  const second = store().activeHarnessTabId;
  store().createHarnessTab();
  const open = store().harnessTabs.map((tab) => tab.workflowName);
  store().closeHarnessTab(second);
  store().createHarnessTab();
  expect(new Set(store().harnessTabs.map((tab) => tab.workflowName)).size).toBe(store().harnessTabs.length);

  useGraphStore.setState({ savedWorkflowNames: [...open, "harness-7", "novelist"] });
  store().createHarnessTab();
  expect(store().savedWorkflowNames).not.toContain(store().workflowName);
  store().loadTemplate("novelist");
  expect(store().workflowName).toBe("novelist-2");
  expect(store().harnessTabs.find((tab) => tab.id === store().activeHarnessTabId)?.workflowName).toBe("novelist-2");
});

test("a custom prompt step asks for a model before running", () => {
  const nodes = [{ id: "ask", type: "loorsNode" as const, position: { x: 0, y: 0 }, data: { kind: "custom" as const, title: "Ask", status: "idle" as const, config: { customNodeId: "ask", runner: "prompt" } } }];
  const missing = () => getHarnessReadiness(nodes, []).modelIssueNode?.id;
  expect(missing()).toBe("ask");
  nodes[0].data.config.runner = "shell";
  expect(missing()).toBeUndefined();
});
