import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AgentPermissionPicker } from "../../src/components/AgentPermissionPicker";

describe("AgentPermissionPicker", () => {
  it("shows the saved mode when nothing is waiting", () => {
    render(<AgentPermissionPicker mode="ask" permMenuOpen={false} onToggle={() => {}} onSelect={() => {}} />);
    expect(screen.getByRole("button").textContent).toMatch(/ask/i);
    expect(screen.queryByText(/when done|al terminar/)).toBeNull();
  });

  it("shows a mode chosen during a response as waiting for it to finish", () => {
    render(<AgentPermissionPicker mode="ask" pendingMode="full_auto" permMenuOpen={false} onToggle={() => {}} onSelect={() => {}} />);
    expect(screen.getByRole("button").textContent).toMatch(/turbo/i);
    expect(screen.getByRole("button").textContent).toMatch(/when done|al terminar/);
  });

  it("reports the chosen mode", async () => {
    const onSelect = vi.fn();
    render(<AgentPermissionPicker mode="ask" permMenuOpen onToggle={() => {}} onSelect={onSelect} />);
    await userEvent.click(screen.getAllByRole("menuitemradio")[3]);
    expect(onSelect).toHaveBeenCalledWith("full_auto");
  });
});
