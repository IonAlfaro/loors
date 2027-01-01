import { beforeEach, expect, test, vi } from "vitest";
import { act, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({ ...(await original<object>()), invoke }));

import { useStudioHandlers } from "../../src/app/studio/studioHandlers";
import type { StudioCore } from "../../src/app/studio/studioCore";
import { WorkflowIoModal } from "../../src/components/WorkflowIoModal";
import { useGraphStore } from "../../src/store/useGraphStore";
import { NODE_BLUEPRINTS, type LoorsNodeKind } from "../../src/types/graph";

const store = useGraphStore.getState;
const node = (id: string, kind: LoorsNodeKind, config = {}) => ({
  id, type: "loorsNode", position: { x: 0, y: 0 }, data: { kind, title: id, status: "idle", config },
});
const canvas = (...nodes: ReturnType<typeof node>[]) => useGraphStore.setState({ nodes: nodes as never });
const modelOf = (id: string) => store().nodes.find((item) => item.id === id)?.data.config.modelPath;

function handlers() {
  const core = {
    ...store(),
    locale: "en",
    setBanner: vi.fn(),
    setTriggerArmed: vi.fn(),
    saveQueue: { current: Promise.resolve() },
    closeInProgress: { current: false },
  } as unknown as StudioCore;
  return renderHook(() => useStudioHandlers(core)).result.current;
}

async function perform(action: "handleRun" | "handleStop") {
  const actions = handlers();
  await act(async () => { await actions[action](); });
}

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue(null);
  useGraphStore.setState({ locale: "en", activeModelPath: "" });
  store().createHarnessTab();
});

test("choosing a model fills the steps without one and leaves the chosen ones", () => {
  canvas(
    node("chosen", "local_model", { modelPath: "C:/models/big.gguf" }),
    node("example", "local_model", NODE_BLUEPRINTS.local_model.defaultConfig),
    node("empty", "local_model", { modelPath: "" }),
  );
  store().setActiveModelPath("C:/models/small.gguf");
  expect(["chosen", "example", "empty"].map(modelOf)).toEqual([
    "C:/models/big.gguf", "C:/models/small.gguf", "C:/models/small.gguf",
  ]);
  store().setNodeModel("chosen", "cloud::openai::gpt");
  expect(modelOf("chosen")).toBe("cloud::openai::gpt");
  expect(store().nodes[0].data.title).toBe("gpt");
  store().undoGraphEdit();
  expect(modelOf("chosen")).toBe("C:/models/big.gguf");
});

test("stopping a workflow without a trigger leaves the triggers of the others armed", async () => {
  const commands = () => invoke.mock.calls.map(([name]) => name);
  canvas(node("in", "task_input"));
  useGraphStore.setState({ runStatus: "running" });
  await perform("handleStop");
  expect(commands()).toContain("stop_workflow");
  expect(commands()).not.toContain("stop_trigger_service");

  canvas(node("in", "trigger"));
  await perform("handleStop");
  expect(commands()).toContain("stop_trigger_service");
  useGraphStore.setState({ runStatus: "idle" });
});

test("a workflow that is running is not started again", async () => {
  canvas(node("in", "task_input"));
  useGraphStore.setState({ runStatus: "running", activeRunId: "run-1" });
  await perform("handleRun");
  expect(invoke.mock.calls.map(([name]) => name)).not.toContain("start_workflow");
  expect(store().activeRunId).toBe("run-1");
  useGraphStore.setState({ runStatus: "idle" });
});

test("a library workflow that is open is shown instead of opened twice", async () => {
  useGraphStore.setState({ savedLibraryName: "report" });
  const opened = store().activeHarnessTabId;
  store().createHarnessTab();
  const tabs = store().harnessTabs.length;
  invoke.mockImplementation(async (name: string) => name === "list_saved_workflows"
    ? [{ name: "report", path: "C:/library/report.json", updated_at: 0, size_bytes: 1 }]
    : null);
  const onNotice = vi.fn();
  const onOpenWorkflow = vi.fn();
  render(
    <WorkflowIoModal
      open
      onClose={vi.fn()}
      onNotice={onNotice}
      onSave={vi.fn()}
      onOpenWorkflow={onOpenWorkflow}
    />,
  );
  const saved = await screen.findByRole("region", { name: "Saved workflows" });
  await userEvent.click(await within(saved).findByRole("button", { name: "Open", exact: true }));
  await waitFor(() => expect(screen.queryByText("Opening workflow…")).toBeNull());
  expect(store().activeHarnessTabId).toBe(opened);
  expect(store().harnessTabs).toHaveLength(tabs);
  expect(onNotice).toHaveBeenCalledWith("\"report\" was already open");
  expect(onOpenWorkflow).toHaveBeenCalledOnce();
});
