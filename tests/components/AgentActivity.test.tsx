import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { AgentHistory } from "../../src/components/AgentHistory";
import { MarkdownContent } from "../../src/components/ChatActivity";
import { chatState, topChatState } from "../../src/components/agent/ChatState";
import { FileOpenerContext } from "../../src/components/agent/fileOpener";
import { PermissionCard } from "../../src/components/agent/PermissionCard";
import { TurnRecap } from "../../src/components/agent/TurnRecap";
import { setLiveOutput } from "../../src/components/agent/liveOutputStore";
import type { AgentWorkspaceCtx } from "../../src/components/agent/useAgentWorkspaceState";
import { Reveal } from "../../src/lib/motion";
import type { AgentChatMessage, AgentToolCallRecord } from "../../src/types/graph";

const call = (id: string, over: Partial<AgentToolCallRecord> = {}): AgentToolCallRecord => ({
  id, name: "read_file", argsJson: JSON.stringify({ path: `${id}.ts` }), status: "success", outputPreview: "",
  durationMs: 1, addedLines: 0, removedLines: 0, undone: false, ...over,
});
const step = (id: string, content: string, toolCalls: AgentToolCallRecord[] = [], thinking = ""): AgentChatMessage =>
  ({ id, role: "assistant", content, thinking, toolCalls, timestamp: 1 });

const history = (messages: AgentChatMessage[], running: boolean, awaitingCallId?: string) => (
  <AgentHistory messages={messages} sessionId="s" running={running} locale="en" modelPath="cloud::p::m" expandedThinking={{}}
    copiedId={null} modelLoadProgress={null} awaitingCallId={awaitingCallId} expandedTools={{}} savedShots={{}}
    onRetry={vi.fn()} onCopy={vi.fn()} onToggleThinking={vi.fn()} onToggleTool={vi.fn()} onUndo={vi.fn()} />
);
const follows = (a: Element, b: Element) => Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);

test("the tools of earlier steps come before the text and its own come after", async () => {
  render(history([step("a", "", [call("first")]), step("b", "The answer", [call("second")])], false));
  const text = await screen.findByText("The answer");
  expect(follows(screen.getByText("first.ts"), text)).toBe(true);
  expect(follows(text, screen.getByText("second.ts"))).toBe(true);
});

test("the latest calls stay in view while the agent works and fold when it finishes", async () => {
  const messages = [step("a", "", ["1", "2", "3", "4"].map((id) => call(id)))];
  vi.useFakeTimers();
  try {
    const { rerender } = render(history(messages, true));
    expect(screen.queryByText("1.ts")).toBeNull();
    expect(screen.getByText("4.ts")).toBeTruthy();
    rerender(history(messages, false));
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(screen.queryByText("4.ts")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Activity/ }));
    expect(screen.getByText("1.ts")).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});

test("a call that waits for permission says so", () => {
  render(history([step("a", "", [call("c", { status: "running" })])], true, "c"));
  expect(screen.getByText("Waiting for approval")).toBeTruthy();
});

test("streamed text ends complete, also when the turn ends before it is all shown", async () => {
  const text = "One paragraph.\n\nAnother **one** with an end.";
  vi.useFakeTimers({ toFake: ["performance", "requestAnimationFrame", "cancelAnimationFrame", "setInterval", "clearInterval"] });
  try {
    const { rerender, container } = render(<MarkdownContent text="One" streaming />);
    rerender(<MarkdownContent text={text} streaming />);
    rerender(<MarkdownContent text={text} />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    await waitFor(() => expect(container.textContent).toBe("One paragraph.Another one with an end."), { timeout: 4000 });
    expect(container.querySelector(".is-writing")).toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

test("a closing part keeps its content until it is gone, but cannot be used", async () => {
  const { rerender, container } = render(<Reveal open><button>Approve</button></Reveal>);
  act(() => rerender(<Reveal open={false}>{null}</Reveal>));
  expect(screen.getByText("Approve")).toBeTruthy();
  expect(container.querySelector(".reveal")!.hasAttribute("inert")).toBe(true);
  await waitFor(() => expect(screen.queryByText("Approve")).toBeNull());
});

test("a successful edit shows its diff without repeating the tool output", () => {
  const diffPreview = "--- a/x.ts\n+++ b/x.ts\n- const a = 1;\n+ const a = 2;";
  const edit = call("e", { name: "edit_file", diffPreview, outputPreview: "File edited", addedLines: 1, removedLines: 1 });
  const { rerender } = render(history([step("a", "", [edit])], true));
  expect(screen.queryByText("File edited")).toBeNull();
  rerender(history([step("a", "", [{ ...edit, status: "error" }])], true));
  expect(screen.getByText("File edited")).toBeTruthy();
});

test("a permission says what will happen in the app's language and shows every argument", () => {
  const request = { requestId: "r", callId: "c", toolName: "run_cmd", summary: "", preview: "", allowances: ["run_cmd:starts:npm test"], always: ["npm test …"] };
  const argsJson = JSON.stringify({ command: "npm test", timeout_secs: 90 });
  const { rerender, container } = render(<PermissionCard request={request} argsJson={argsJson} locale="en" onDecide={vi.fn()} />);
  expect(screen.getByText("The agent wants to run a command")).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Reject/ })).toBeTruthy();
  expect(container.textContent).toContain("npm test");
  expect(container.textContent).toContain("timeout_secs");
  rerender(<PermissionCard request={request} argsJson={argsJson} locale="es" onDecide={vi.fn()} />);
  expect(screen.getByText("El agente quiere ejecutar un comando")).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Rechazar/ })).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Permitir siempre.*npm test …/ })).toBeTruthy();
  rerender(<PermissionCard request={{ ...request, always: [] }} argsJson={argsJson} locale="en" onDecide={vi.fn()} />);
  expect(screen.queryByRole("button", { name: /^Always allow/ })).toBeNull();
});

test("the end of a turn says what changed in the app's language, and undoing asks first", async () => {
  const edit = call("e", { name: "edit_file", filePath: "x.ts", addedLines: 4, removedLines: 1 });
  const run = call("t", { name: "run_cmd", argsJson: JSON.stringify({ command: "npm test" }), exitCode: 0 });
  const undoEdits = vi.fn(async () => {});
  const ctx = (locale: string) => ({ locale, isCurrentRunning: false, undoEdits, session: { id: "s", messages: [step("a", "", [edit, run])] } }) as unknown as AgentWorkspaceCtx;
  const { rerender } = render(<TurnRecap ctx={ctx("es")} />);
  expect(screen.getByText("Tests en verde")).toBeTruthy();
  rerender(<TurnRecap ctx={ctx("en")} />);
  expect(screen.getByText("Tests passed")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  expect(undoEdits).not.toHaveBeenCalled();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Yes, undo" })); });
  expect(undoEdits).toHaveBeenCalledWith([{ messageId: "a", callId: "e" }]);
});

test("a running command shows what it prints, without colour codes", () => {
  render(history([step("a", "", [call("live", { name: "run_cmd", status: "running" })])], true));
  act(() => setLiveOutput("live", "\x1b[32mok\x1b[0m one\r\n10%\r90%"));
  expect(document.querySelector(".activity-live-output")!.textContent).toBe("ok one\n90%");
});

test("reasoning says how long it took, in the block's total", () => {
  const timed = (id: string, content: string, thinkingMs: number) => ({ ...step(id, content, [call(id)], "hm"), thinkingMs });
  render(history([timed("a", "", 5000), timed("b", "Done", 7000)], false));
  expect(screen.getByText("Thought for 12s")).toBeTruthy();
});

test("a file of the project opens from a tool row and from the text", async () => {
  const open = vi.fn();
  render(<FileOpenerContext.Provider value={{ workspace: "/p", open }}>{history([step("a", "See `src/x.ts:4` and `array.map`", [call("read")])], false)}</FileOpenerContext.Provider>);
  fireEvent.click(await screen.findByRole("button", { name: "src/x.ts:4" }));
  fireEvent.click(screen.getByRole("button", { name: "read.ts" }));
  expect(open.mock.calls).toEqual([["src/x.ts"], ["read.ts"]]);
  expect(screen.queryByRole("button", { name: "array.map" })).toBeNull();
});

test("a chat of the sidebar says what matters most about it", () => {
  const state = (over: object) => chatState({ permissions: {}, questions: {}, runningSessionIds: [], unreadChats: {}, turnOutcomes: {}, ...over } as never, "s");
  expect(state({})).toBeNull();
  expect(state({ runningSessionIds: ["s"], permissions: { s: {} } })).toBe("waiting");
  expect(state({ runningSessionIds: ["s"], unreadChats: { s: "unread" } })).toBe("running");
  expect(state({ unreadChats: { s: "unread" } })).toBe("unread");
  expect(state({ unreadChats: { s: "unread" }, turnOutcomes: { s: { status: "error" } } })).toBe("failed");
  expect(topChatState([null, "unread", "waiting"])).toBe("waiting");
});
