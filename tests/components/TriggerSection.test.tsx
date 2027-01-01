import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { TriggerSection } from "../../src/components/inspector/sections/TriggerSection";
import type { InspectorCtx } from "../../src/components/inspector/nodeView";

function renderTrigger(config: Record<string, unknown>) {
  const updateNodeConfig = vi.fn();
  const ctx = {
    cfg: config,
    node: { id: "trigger" },
    L: (text: string) => text,
    updateNodeConfig,
    fieldWarning: () => null,
  } as unknown as InspectorCtx;
  render(<TriggerSection ctx={ctx} />);
  return updateNodeConfig;
}

describe("TriggerSection", () => {
  it("preserves Telegram scheduling fields and updates", () => {
    const update = renderTrigger({ triggerType: "telegram", scheduleMinutes: 5 });
    fireEvent.change(screen.getByLabelText(/Message those runs receive/), { target: { value: "/check" } });
    expect(update).toHaveBeenCalledWith("trigger", { scheduleMessage: "/check" });
    fireEvent.change(screen.getByLabelText("Also run on its own every (minutes, 0 = never)"), { target: { value: "-3" } });
    expect(update).toHaveBeenCalledWith("trigger", { scheduleMinutes: 0 });
  });

  it("renders email configuration and updates its polling interval", () => {
    const update = renderTrigger({ triggerType: "email", emailMode: "poll_api" });
    fireEvent.change(screen.getByLabelText("Poll interval (seconds)"), { target: { value: "1" } });
    expect(update).toHaveBeenCalledWith("trigger", { emailPollSeconds: 15 });
  });

  it("keeps concurrency settings available for scheduled triggers", () => {
    const update = renderTrigger({ triggerType: "cron", concurrencyPolicy: "parallel" });
    fireEvent.change(screen.getByLabelText("Max concurrent runs"), { target: { value: "40" } });
    expect(update).toHaveBeenCalledWith("trigger", { maxConcurrent: 32 });
  });
});
