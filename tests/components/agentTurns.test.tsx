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
    const turnId = (turns()[0][1] as { turnId: string }).turnId;
    answers.list_agent_turns = () => [{ sessionId: id, turnId }];
    answers.attach_agent_turn = () => ({
      turnId, session: result.current.session, events: [], seq: 3, elapsedMs: 10,
      request: {
        type: "permission_requested", session_id: id, message_id: "a", call_id: "c", request_id: "r",
        tool_name: "delete_file", summary: "Delete", preview: "{}", allowances: [], always: [],
      },
    });
    await act(async () => { listeners.get("loors://events-missed")?.({ payload: null }); });
    await waitFor(() => expect(result.current.permissionReq?.requestId).toBe("r"));
  });

  it("goes on with a turn whose connection was cut", async () => {
    const { result } = await start();
    act(() => { void result.current.sendTurn("work"); });
    await waitFor(() => expect(turns()).toHaveLength(1));
    let finish: (answer: unknown) => void = () => {};
    answers.wait_agent_turn = () => new Promise((resolve) => { finish = resolve; });
    const user = { id: "u", role: "user", content: "work", toolCalls: [], timestamp: 1 };
    await act(async () => { failTurn(new TypeError("Failed to fetch")); });
    expect(result.current.isCurrentRunning).toBe(true);
    expect(result.current.error).toBeNull();
    const done = { ...user, id: "a", role: "assistant", content: "done" };
    await act(async () => { finish({ session: { ...result.current.session, messages: [user, done] } }); });
    await waitFor(() => expect(result.current.isCurrentRunning).toBe(false));
    expect(result.current.session.messages.map((m) => m.content)).toEqual(["work", "done"]);
    expect(result.current.input).toBe("");
  });

  it("finds a running turn also when the connection was already open", async () => {
    const session = { id: "s9", title: "Old chat", workspace: "", modelPath: "cloud::p::m", permissionMode: "ask", messages: [], updatedAt: 1 };
    answers.list_agent_turns = () => [{ sessionId: "s9", turnId: "t9" }];
    answers.attach_agent_turn = () => ({ turnId: "t9", session, events: [], seq: 0, request: null, elapsedMs: 1 });
    answers.wait_agent_turn = () => new Promise(() => {});
    const { result } = renderHook(() => useAgentWorkspaceState());
    await waitFor(() => expect(result.current.session.id).toBe("s9"));
    expect(result.current.isCurrentRunning).toBe(true);
  });

  it("shows a turn that was running before the page was opened and follows it to the end", async () => {
    const { result } = await start();
    const token = (seq: number, text: string) => ({
      type: "token", session_id: "s9", turn_id: "t9", message_id: "a", is_thinking: false, token: text, seq,
    });
    const user = { id: "u", role: "user", content: "work", toolCalls: [], timestamp: 1 };
    const session = { ...result.current.session, id: "s9", title: "Old chat", messages: [user] };
    let attach: (answer: unknown) => void = () => {};
    let finish: (answer: unknown) => void = () => {};
    answers.list_agent_turns = () => [{ sessionId: "s9", turnId: "t9" }];
    answers.attach_agent_turn = () => new Promise((resolve) => { attach = resolve; });
    answers.wait_agent_turn = () => new Promise((resolve) => { finish = resolve; });
    const live = (event: unknown) => listeners.get("loors://agent-chat-event")?.({ payload: event });

    await act(async () => { listeners.get("loors://events-connected")?.({ payload: null }); });
    // These arrive while the beginning is asked for: the first one is already in the answer.
    act(() => { live(token(2, "two ")); live(token(3, "three ")); });
    await act(async () => {
      attach({ turnId: "t9", session, events: [token(2, "one two ")], seq: 2, request: null, elapsedMs: 5000 });
    });
    act(() => live(token(4, "four")));
    await waitFor(() => expect(result.current.session.messages.at(-1)?.content).toBe("one two three four"));
    expect(result.current.session.id).toBe("s9");
    expect(result.current.isCurrentRunning).toBe(true);

    const done = { ...user, id: "a", role: "assistant", content: "one two three four five" };
    await act(async () => { finish({ session: { ...session, messages: [user, done] } }); });
    await waitFor(() => expect(result.current.isCurrentRunning).toBe(false));
    expect(result.current.session.messages.at(-1)?.content).toBe("one two three four five");
  });
});
