import { expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { ConversationSettings } from "../../src/components/agent/composer/ConversationSettings";

function context(workspace: string) {
  return {
    locale: "en",
    session: { id: "chat", workspace, modelPath: "local.gguf", useRag: false, enabledSkills: [] },
    sessionRef: { current: { id: "chat", workspace, useRag: false } },
    cloudProviders: [], localModels: [], hiddenModels: [], skills: [],
    compactPopoverOpen: true, compactPopoverRef: { current: null }, setCompactPopoverOpen: vi.fn(),
    usage: null, effectiveMaxTokens: 0, contextLabel: "Context", contextLevel: "ok", contextHint: "",
    formatTokens: String, usedPct: 0, compactPct: 0, isCurrentRunning: false, persistSession: vi.fn(),
  } as unknown as Parameters<typeof ConversationSettings>[0]["ctx"];
}

it("keeps technical settings collapsed and shows project search for a linked project", () => {
  render(<ConversationSettings ctx={context("/project")} />);
  expect(screen.getByRole("dialog", { name: "Conversation settings" })).toBeTruthy();
  expect(screen.getByRole("switch", { name: /Project search/ })).toBeTruthy();
  const advanced = screen.getByText("Advanced").closest("details");
  expect(advanced?.open).toBe(false);
  expect(screen.getByRole("switch", { name: /Format edited files/ }).closest("details")).toBe(advanced);
});

it("does not offer project search without a project", () => {
  render(<ConversationSettings ctx={context("")} />);
  expect(screen.queryByRole("switch", { name: /Project search/ })).toBeNull();
});
