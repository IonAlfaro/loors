import { fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { AgentUserMessage } from "../../src/components/AgentUserMessage";
import { RewoundBar } from "../../src/components/agent/composer/ComposerRewound";
import type { AgentChatMessage } from "../../src/types/graph";

const message = (id: string, role: "user" | "assistant" = "user"): AgentChatMessage =>
  ({ id, role, content: `text of ${id}`, thinking: "", toolCalls: [], timestamp: 1 });

test("a message offers to go back to it, with the files only when they changed since", () => {
  const onFrom = vi.fn();
  const shown = (editsAfter: boolean, working = false) => (
    <AgentUserMessage msg={message("u1")} locale="en" canRetry={false} deferred={false} onRetry={vi.fn()}
      onFrom={working ? undefined : onFrom} editsAfter={editsAfter} />
  );
  const { rerender } = render(shown(true));
  const choose = (label: string) => {
    fireEvent.click(screen.getByRole("button", { name: "Go back or fork" }));
    fireEvent.click(screen.getByRole("menuitem", { name: label }));
  };
  choose("Go back here and undo the file changes");
  choose("Go back here and keep the files");
  choose("Go on from here in a new conversation");
  expect(onFrom.mock.calls.map(([msg, where]) => [msg.id, where])).toEqual([["u1", "files"], ["u1", "conversation"], ["u1", "fork"]]);

  rerender(shown(false));
  fireEvent.click(screen.getByRole("button", { name: "Go back or fork" }));
  expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Go back here", "Go on from here in a new conversation"]);
  rerender(shown(false, true));
  expect(screen.queryByRole("button", { name: "Go back or fork" })).toBeNull();
});

test("what going back took out can be brought back, and what it left is told", () => {
  const onBringBack = vi.fn();
  const rewound = { messages: [message("u1"), message("a1", "assistant"), message("u2")], files: [] };
  const { unmount } = render(
    <RewoundBar session={{ rewound }} locale="en" onBringBack={onBringBack}
      notes={{ kept: [{ path: "src/a.ts", reason: "it changed" }], commands: 2 }} />);
  expect(screen.getByRole("status").textContent).toContain("You went back 2 messages.");
  expect(screen.getByText("src/a.ts")).toBeTruthy();
  expect(screen.getByText("What the agent's commands did is not undone.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Bring back" }));
  expect(onBringBack).toHaveBeenCalledOnce();
  unmount();
  render(<RewoundBar session={{}} notes={null} locale="en" onBringBack={onBringBack} />);
  expect(screen.queryByRole("button", { name: "Bring back" })).toBeNull();
});
