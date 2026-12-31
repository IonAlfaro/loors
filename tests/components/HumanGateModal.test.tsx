import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { GateForm, HumanGateModal } from "../../src/components/HumanGateModal";
import { useGraphStore } from "../../src/store/useGraphStore";

const gate = (over: Record<string, unknown> = {}) => ({
  requestId: "req-1", nodeTitle: "Release gate", iteration: 3, message: "Please review",
  gitDiff: "", ...over,
});
const setStore = (state: Record<string, unknown>) => useGraphStore.setState(state as never);

function Harness({ schema, initial = {} }: { schema: Record<string, unknown>; initial?: Record<string, unknown> }) {
  const [data, setData] = useState<Record<string, unknown>>(initial);
  return (
    <>
      <GateForm schema={schema} data={data} onChange={setData} />
      <output data-testid="data">{JSON.stringify(data)}</output>
    </>
  );
}
const dataOf = () => JSON.parse(screen.getByTestId("data").textContent ?? "{}");

describe("GateForm", () => {
  it("renders fields in x-order, marks required ones and falls back to the key as label", () => {
    render(<Harness schema={{
      properties: { a: { type: "string", title: "Alpha" }, b: { type: "string" }, c: { type: "string", title: "Gamma" } },
      required: ["c"], "x-order": ["c", "a"],
    }} />);
    const labels = screen.getAllByRole("textbox").map((el) => el.closest("label")?.textContent);
    expect(labels).toEqual(["Gamma *", "Alpha", "b"]);
  });

  it("writes typed values, numbers, booleans and enum choices back through onChange", async () => {
    render(<Harness schema={{ properties: {
      name: { type: "string", title: "Name" },
      count: { type: "integer", title: "Count" },
      ok: { type: "boolean", title: "Ok" },
      level: { enum: [1, 2], title: "Level" },
    } }} />);
    await userEvent.type(screen.getByRole("textbox"), "Ada");
    await userEvent.type(screen.getByRole("spinbutton"), "7");
    await userEvent.click(screen.getByRole("checkbox"));
    await userEvent.selectOptions(screen.getByRole("combobox"), "2");
    expect(dataOf()).toEqual({ name: "Ada", count: 7, ok: true, level: 2 });
  });

  it("clears a number back to undefined when the field is emptied", async () => {
    render(<Harness schema={{ properties: { count: { type: "number", title: "Count" } } }} initial={{ count: 4 }} />);
    await userEvent.clear(screen.getByRole("spinbutton"));
    expect(dataOf()).toEqual({});
  });

  it("uses a textarea for long or textarea-format fields", () => {
    render(<Harness schema={{ properties: {
      short: { type: "string", title: "Short" },
      long: { type: "string", title: "Long", maxLength: 500 },
      free: { type: "string", title: "Free", format: "textarea" },
    } }} />);
    expect(document.querySelectorAll("textarea")).toHaveLength(2);
    expect(document.querySelectorAll('input[type="text"]')).toHaveLength(1);
  });
});

describe("HumanGateModal", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
    setStore({ locale: "en", pendingGates: [], activeHarnessTabId: "tab-1" });
  });

  it("renders nothing when no gate is pending", () => {
    render(<HumanGateModal />);
    expect(screen.queryByRole("dialog", { hidden: true })).toBeNull();
  });

  it("shows the gate, approves it with the pre-filled form and clears the gate", async () => {
    setStore({ pendingGates: [gate({
      formSchema: { properties: { reason: { type: "string", title: "Reason" } } },
      formInitial: { reason: "ship it" },
    })] });
    render(<HumanGateModal />);
    expect(screen.getByText("Release gate · Iteration #3")).toBeTruthy();
    expect(screen.getByText("(No content or Git changes to preview)")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: /Approve and continue/ }));
    expect(invoke).toHaveBeenCalledWith("resolve_human_gate", {
      tabId: "tab-1",
      decision: { request_id: "req-1", approved: true, feedback: null, data: { reason: "ship it" } },
    });
    expect(useGraphStore.getState().pendingGates).toEqual([]);
  });

  it("closes when the gate is answered through another channel", () => {
    setStore({ pendingGates: [gate()] });
    render(<HumanGateModal />);
    act(() => useGraphStore.getState().applyEngineEvent({ type: "human_gate_resolved", request_id: "req-1", run_id: "run-1" }));
    expect(screen.queryByText("Please review")).toBeNull();
  });

  it("leaves open a gate that arrived while the previous one was being answered", async () => {
    invoke.mockImplementationOnce(async () => setStore({ pendingGates: [gate({ requestId: "req-2" })] }));
    setStore({ pendingGates: [gate()] });
    render(<HumanGateModal />);
    await userEvent.click(screen.getByRole("button", { name: /Approve and continue/ }));
    expect(useGraphStore.getState().pendingGates.map((g) => g.requestId)).toEqual(["req-2"]);
  });

  it("asks for two approvals one after the other, each with its own feedback", async () => {
    setStore({ pendingGates: [gate(), gate({ requestId: "req-2", nodeTitle: "Second gate" })] });
    render(<HumanGateModal />);
    expect(screen.getByText(/Approvals waiting: 2/)).toBeTruthy();
    await userEvent.type(screen.getByRole("textbox"), "only for the first");
    await userEvent.click(screen.getByRole("button", { name: /Reject and retry/ }));
    expect(screen.getByText("Second gate · Iteration #3")).toBeTruthy();
    expect(screen.queryByText(/Approvals waiting/)).toBeNull();
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("");
    await userEvent.click(screen.getByRole("button", { name: /Approve and continue/ }));
    expect(invoke.mock.calls.map(([, args]) => [args.decision.request_id, args.decision.approved]))
      .toEqual([["req-1", false], ["req-2", true]]);
    expect(useGraphStore.getState().pendingGates).toEqual([]);
  });

  it("closes when the gate is answered through another channel", () => {
    setStore({ pendingGate: gate() });
    render(<HumanGateModal />);
    act(() => useGraphStore.getState().applyEngineEvent({ type: "human_gate_resolved", request_id: "req-1", run_id: "run-1" }));
    expect(screen.queryByText("Please review")).toBeNull();
  });

  it("leaves open a gate that arrived while the previous one was being answered", async () => {
    invoke.mockImplementationOnce(async () => setStore({ pendingGate: gate({ requestId: "req-2" }) }));
    setStore({ pendingGate: gate() });
    render(<HumanGateModal />);
    await userEvent.click(screen.getByRole("button", { name: /Approve and continue/ }));
    expect(useGraphStore.getState().pendingGate?.requestId).toBe("req-2");
  });

  it("rejects with trimmed feedback and sends no form data", async () => {
    setStore({ pendingGates: [gate()] });
    render(<HumanGateModal />);
    await userEvent.type(screen.getByRole("textbox"), "  cover empty arrays ");
    await userEvent.click(screen.getByRole("button", { name: /Reject and retry/ }));
    expect(invoke).toHaveBeenCalledWith("resolve_human_gate", {
      tabId: "tab-1",
      decision: { request_id: "req-1", approved: false, feedback: "cover empty arrays", data: null },
    });
  });

  it("keeps the gate open and shows the server's reason when the decision is refused", async () => {
    invoke.mockRejectedValueOnce(new Error("Four eyes: you started this run"));
    setStore({ pendingGates: [gate({ fourEyes: true })] });
    render(<HumanGateModal />);
    await userEvent.click(screen.getByRole("button", { name: /Approve and continue/ }));
    expect(await screen.findByText("Four eyes: you started this run")).toBeTruthy();
    expect(useGraphStore.getState().pendingGates).toHaveLength(1);
    expect(screen.getByText(/the person who started this run cannot decide it/)).toBeTruthy();
  });

  it("stops the workflow from the gate", async () => {
    setStore({ pendingGates: [gate()] });
    render(<HumanGateModal />);
    await userEvent.click(screen.getByRole("button", { name: "Stop workflow" }));
    expect(invoke).toHaveBeenCalledWith("stop_workflow", { tabId: "tab-1" });
  });

  it("warns when the gate has been escalated", () => {
    setStore({ pendingGates: [gate({ slaStage: "escalated" })] });
    render(<HumanGateModal />);
    expect(screen.getByText(/has been escalated/)).toBeTruthy();
  });
});
