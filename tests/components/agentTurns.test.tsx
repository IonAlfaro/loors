import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useAgentWorkspaceState } from "../../src/components/agent/useAgentWorkspaceState";
import { useGraphStore } from "../../src/store/useGraphStore";

const { invoke, listeners } = vi.hoisted(() => ({
  invoke: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock("../../src/lib/bridge", async (original) => ({
  ...(await original<object>()),
  invoke,
  listen: async (event: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(event, handler);
    return () => listeners.delete(event);
  },
}));

type Session = { id: string; messages: unknown[]; revision?: number };
const saved = new Map<string, Session>();
let failTurn: (error: Error) => void;
let notices: { sessionId: string; message: string }[];
let answers: Record<string, () => unknown>;

const turns = () => invoke.mock.calls.filter(([command]) => command === "run_agent_turn");
const start = async () => {
  const hook = renderHook(() => useAgentWorkspaceState());
  await waitFor(() => expect(hook.result.current.session.modelPath).toBe("cloud::p::m"));
  return hook;
};

describe("agent turns", () => {
  beforeEach(() => {
    localStorage.clear();
    listeners.clear();
    saved.clear();
    notices = [];
    answers = {};
    useGraphStore.setState({ activeModelPath: "cloud::p::m" });
    invoke.mockReset();
    invoke.mockImplementation(async (command: string, args?: { id?: string }) => {
      if (answers[command]) return answers[command]();
      if (command === "run_agent_turn") return new Promise((_, reject) => { failTurn = reject; });
      if (command === "load_agent_session") {
        const session = saved.get(args?.id ?? "");
        if (!session) throw new Error("not found");
        return session;
      }
      if (command === "take_bg_notices") return notices.splice(0);
      if (/^(list_|scan_|get_cloud|find_|search_)/.test(command)) return [];
      if (command === "get_runtime_status") return { installed: [] };
      return "";
    });
  });

  it("gives back a message that was not sent together with what was typed meanwhile", async () => {
    const { result } = await start();
    act(() => { result.current.setInput("first"); result.current.setPendingAttachments(["a.txt"]); });
    act(() => { void result.current.sendTurn("first"); });
    await waitFor(() => expect(turns()).toHaveLength(1));
    expect(result.current.input).toBe("");
    act(() => { result.current.setInput("second"); result.current.setPendingAttachments(["b.txt"]); });
    await act(async () => { failTurn(new Error("offline")); });
    await waitFor(() => expect(result.current.isCurrentRunning).toBe(false));
    expect(result.current.input).toBe("first\n\nsecond");
    expect(result.current.pendingAttachments).toEqual(["a.txt", "b.txt"]);
  });

  it("keeps what was typed after a message that is sent again when the memory was busy", async () => {
    const { result } = await start();
    act(() => { void result.current.sendTurn("first"); });
    await waitFor(() => expect(turns()).toHaveLength(1));
    act(() => result.current.setInput("second"));
    await act(async () => { failTurn(new Error("__GPU_BUSY_HARNESS__")); });
    await waitFor(() => expect(result.current.gpuBusyPrompt).toBe("first"));
    act(() => { void result.current.sendTurn("first", true); });
    await waitFor(() => expect(turns()).toHaveLength(2));
    expect(result.current.input).toBe("second");
  });

  it("sends once when Enter is pressed twice while the conversation is being saved", async () => {
    const { result } = await start();
    let finishSave: (session: unknown) => void = () => {};
    answers.save_agent_session = () => new Promise((resolve) => { finishSave = resolve; });
    const session = { ...result.current.session, messages: [{ id: "m", role: "user", content: "hi", toolCalls: [], timestamp: 1 }] };
    act(() => { void result.current.persistSession(session as never); });
    act(() => { void result.current.sendTurn("once"); void result.current.sendTurn("once"); });
    await act(async () => { finishSave({ ...session, revision: 2 }); });
    await waitFor(() => expect(turns()).toHaveLength(1));
    expect(result.current.messageQueue).toHaveLength(0);
    expect(invoke.mock.calls.some(([command]) => command === "steer_agent_turn")).toBe(false);
  });

  it("leaves a task notice that could not be delivered in the queue, not in the composer", async () => {
    const { result } = await start();
    const message = "[Background task finished] build";
    notices.push({ sessionId: result.current.session.id, message });
    await waitFor(() => expect(turns()).toHaveLength(1), { timeout: 3000 });
    await act(async () => { failTurn(new Error("offline")); });
    await waitFor(() => expect(result.current.isCurrentRunning).toBe(false));
    expect(result.current.input).toBe("");
    expect(result.current.messageQueue.map((item) => item.text)).toEqual([message]);
    expect(turns()).toHaveLength(1);
  });

  it("asks what the agent is waiting for after events were missed", async () => {
    const { result } = await start();
    act(() => { void result.current.sendTurn("delete it"); });
    await waitFor(() => expect(turns()).toHaveLength(1));
    const id = result.current.session.id;
    answers.pending_agent_request = () => ({
      type: "permission_requested", session_id: id, message_id: "a", call_id: "c", request_id: "r",
      tool_name: "delete_file", summary: "Delete", preview: "{}",
    });
    await act(async () => { listeners.get("loors://events-missed")?.({ payload: null }); });
    await waitFor(() => expect(result.current.permissionReq?.requestId).toBe("r"));
  });
});
