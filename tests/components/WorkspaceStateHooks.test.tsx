import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { AgentSession } from "../../src/types/graph";
import { useChatSignals } from "../../src/components/agent/workspaceState/useChatSignals";
import { useProjectList } from "../../src/components/agent/workspaceState/useProjectList";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", () => ({ invoke }));

describe("workspace state hooks", () => {
  it("clears unread status when a conversation is opened and keeps other questions", () => {
    const activeSessionIdRef = { current: "a" };
    const { result, rerender } = renderHook(
      ({ id }) => useChatSignals({ session: { id } as AgentSession, activeSessionIdRef }),
      { initialProps: { id: "a" } },
    );
    act(() => {
      result.current.setUnreadChats({ b: "unread", c: "failed" });
      result.current.setPendingQuestion({} as never, "c");
    });
    activeSessionIdRef.current = "b";
    rerender({ id: "b" });
    expect(result.current.unreadChats).toEqual({ c: "failed" });
    expect(result.current.questions).toHaveProperty("c");
  });

  it("refreshes projects on session changes and ignores stale responses", async () => {
    let resolveFirst!: (value: unknown[]) => void;
    invoke.mockReturnValueOnce(new Promise((resolve) => { resolveFirst = resolve; }));
    invoke.mockResolvedValueOnce([{ workspace: "/new-project" }]);
    const setError = vi.fn();
    const { result, unmount } = renderHook(() => useProjectList({ setError }));
    act(() => {
      result.current.refreshSessions();
      window.dispatchEvent(new Event("loors:sessions-changed"));
    });
    await waitFor(() => expect(result.current.sessions).toEqual([{ workspace: "/new-project" }]));
    await act(async () => resolveFirst([{ workspace: "/old-project" }]));
    expect(result.current.sessions).toEqual([{ workspace: "/new-project" }]);
    expect(result.current.projects).toContain("/new-project");
    unmount();
  });
});
