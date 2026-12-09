import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { ConsolePanel } from "../../src/components/ConsolePanel";
import { useGraphStore } from "../../src/store/useGraphStore";

type Entry = { id: string; timestamp: string; nodeId: string; nodeTitle: string; iteration: number; stream: string; text: string };
const log = (id: string, over: Partial<Entry> = {}): Entry => ({
  id, timestamp: "2026-01-01T00:00:00Z", nodeId: "n1", nodeTitle: "Agent", iteration: 1, stream: "stdout", text: `line ${id}`, ...over,
});
const node = (id: string, kind: string, over: Record<string, unknown> = {}) => ({
  id, type: "loorsNode", position: { x: 0, y: 0 },
  data: { kind, title: `${kind} ${id}`, status: "idle", config: {}, ...over },
});
const setStore = (state: Record<string, unknown>) => useGraphStore.setState(state as never);

describe("ConsolePanel", () => {
  beforeEach(() => {
    invoke.mockReset();
    setStore({ locale: "en", nodes: [], edges: [], logs: [], nodeResults: {}, runStatus: "idle", runSummary: "",
      currentIteration: 0, maxIterations: 0, consoleOpen: true, swarmAgents: [], swarmMessages: [] });
  });

  it("shows the run status and the log count on the Logs tab", () => {
    setStore({ runStatus: "running", currentIteration: 2, maxIterations: 5, logs: [log("a"), log("b")] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.getByText("Running")).toBeTruthy();
    expect(screen.getByText("· #2/5")).toBeTruthy();
    expect(screen.getByRole("tab", { name: /Logs/ }).textContent).toContain("2");
  });

  it("translates the status when the locale changes", () => {
    setStore({ locale: "es", runStatus: "completed" });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.getByText("Completado")).toBeTruthy();
  });

  it("filters log lines by search text", async () => {
    setStore({ logs: [log("a", { text: "alpha result" }), log("b", { text: "beta result" })] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.getByText("2 / 2")).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Search messages or nodes"), "alpha");
    expect(screen.getByText("1 / 2")).toBeTruthy();
    expect(screen.queryByText("beta result")).toBeNull();
  });

  it("filters log lines by channel", async () => {
    setStore({ logs: [log("a", { stream: "stderr", text: "boom" }), log("b", { stream: "stdout", text: "fine" })] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    await userEvent.selectOptions(screen.getByLabelText("Log channel"), "stderr");
    expect(screen.getByText("1 / 2")).toBeTruthy();
  });

  it("only offers the iteration filter when there is more than one iteration", () => {
    setStore({ logs: [log("a", { iteration: 1 })] });
    const { unmount } = render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.queryByLabelText("Filter by iteration")).toBeNull();
    unmount();
    setStore({ logs: [log("a", { iteration: 1 }), log("b", { iteration: 2 })] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.getByLabelText("Filter by iteration")).toBeTruthy();
  });

  it("points to the failed step and focuses it", async () => {
    const onFocusNode = vi.fn();
    setStore({ runStatus: "failed", runSummary: "Tool crashed", nodes: [node("n9", "agent", { status: "error", title: "Writer" })] });
    render(<ConsolePanel onFocusNode={onFocusNode} />);
    expect(screen.getByText("Writer")).toBeTruthy();
    expect(screen.getByText("Tool crashed")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "View step" }));
    expect(onFocusNode).toHaveBeenCalledWith("n9");
  });

  it("opens a generated document and reports a failure to open it", async () => {
    const onFocusNode = vi.fn();
    invoke.mockRejectedValueOnce(new Error("nope"));
    setStore({
      runStatus: "completed",
      nodes: [node("p1", "create_pdf")],
      nodeResults: { p1: { status: "success", run_id: "r1", value_preview: "out/report.pdf", value_truncated: false } },
    });
    render(<ConsolePanel onFocusNode={onFocusNode} />);
    await userEvent.click(screen.getByRole("button", { name: "Open report.pdf" }));
    expect(invoke).toHaveBeenCalledWith("open_workflow_document", { workspace: ".", relPath: "out/report.pdf" });
    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    expect(onFocusNode).toHaveBeenCalledWith("p1");
  });

  it("hides documents that are intermediate or truncated", () => {
    setStore({
      runStatus: "completed",
      nodes: [node("p1", "create_pdf", { config: { intermediateDocument: true } }), node("e1", "create_excel")],
      nodeResults: {
        p1: { status: "success", run_id: "r", value_preview: "a.pdf", value_truncated: false },
        e1: { status: "success", run_id: "r", value_preview: "b.xlsx", value_truncated: true },
      },
    });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    expect(screen.queryByRole("button", { name: /Open/ })).toBeNull();
  });

  it("clears the logs and collapses the panel from the bar", async () => {
    setStore({ logs: [log("a")] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    await userEvent.click(screen.getByTitle("Clear logs"));
    expect(useGraphStore.getState().logs).toHaveLength(0);
    await userEvent.click(screen.getByTitle("Collapse console"));
    expect(useGraphStore.getState().consoleOpen).toBe(false);
  });

  it("loads the workspace diff when reviewing changes after a human gate", async () => {
    invoke.mockResolvedValueOnce("");
    setStore({
      runStatus: "completed",
      nodes: [node("t", "task_input", { config: { workspace: "C:/proj" } }), node("g", "human_gate", { status: "success" })],
    });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Review changes" }));
    expect(invoke).toHaveBeenCalledWith("get_workspace_diff", { workspace: "C:/proj" });
    expect(await screen.findByText("(No changes in current workspace)")).toBeTruthy();
  });

  it("explains that the diff needs the desktop app when the command fails", async () => {
    invoke.mockRejectedValueOnce(new Error("no bridge"));
    setStore({ runStatus: "completed", nodes: [node("g", "human_gate", { status: "success" })] });
    render(<ConsolePanel onFocusNode={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Review changes" }));
    expect(await screen.findByText("Workspace diff is only available in the desktop app.")).toBeTruthy();
  });
});
