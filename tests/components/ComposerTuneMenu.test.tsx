import { describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Bot, MessageSquare } from "lucide-react";
import { ComposerTuneMenu } from "../../src/components/agent/composer/ComposerTuneMenu";

const workModes = [
  { id: "chat", label: "Chat", icon: MessageSquare, description: "Chat without tools" },
  { id: "agent", label: "Agent", icon: Bot, description: "Carry out tasks" },
] as const;

function setup(over: Partial<Parameters<typeof ComposerTuneMenu<"chat" | "agent">>[0]> = {}) {
  const props = {
    workMode: "agent" as const, workModes, onWorkMode: vi.fn(),
    effort: "medium" as const, modelPath: "", onEffort: vi.fn(),
    permission: "ask" as const, onPermission: vi.fn(), ...over,
  };
  render(<ComposerTuneMenu<"chat" | "agent"> {...props} />);
  return { ...props, trigger: screen.getByRole("button") };
}

describe("ComposerTuneMenu", () => {
  it("says the mode, the effort and the permissions without opening it", () => {
    const { trigger } = setup();
    expect(trigger.textContent).toMatch(/Agent/);
    expect(trigger.textContent).toMatch(/medium|medio/i);
    expect(trigger.textContent).toMatch(/ask before acting|preguntar antes de actuar/i);
    expect(screen.queryByText(/when done|al terminar/)).toBeNull();
  });

  it("shows permissions chosen during a response as waiting for it to finish", () => {
    const { trigger } = setup({ pendingPermission: "full_auto" });
    expect(trigger.textContent).toMatch(/turbo/i);
    expect(trigger.textContent).toMatch(/when done|al terminar/);
  });

  it("reports each choice and stays open to make another", async () => {
    const { trigger, onWorkMode, onEffort, onPermission } = setup();
    await userEvent.click(trigger);
    const menu = within(screen.getByRole("dialog"));
    await userEvent.click(menu.getByRole("button", { name: "Chat" }));
    await userEvent.click(menu.getByRole("button", { name: /^(high|alto)$/i }));
    await userEvent.click(menu.getByRole("button", { name: /turbo/i }));
    expect(onWorkMode).toHaveBeenCalledWith("chat");
    expect(onEffort).toHaveBeenCalledWith("high");
    expect(onPermission).toHaveBeenCalledWith("full_auto");
    expect(screen.queryByRole("dialog")).not.toBeNull();
  });

  it("closes with Escape and gives the focus back to its button", async () => {
    const { trigger } = setup();
    await userEvent.click(trigger);
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });
});
