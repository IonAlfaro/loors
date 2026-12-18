import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { SimulateButton } from "../../src/components/SimulateButton";

const invoke = vi.fn();
vi.mock("../../src/lib/bridge", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));

describe("SimulateButton", () => {
  it("lists what the workflow would have done", async () => {
    invoke.mockResolvedValueOnce({
      calls: [{ nodeId: "mail", title: "Send invoice", kind: "email", summary: { to: "ana@example.com" }, port: "sent" }],
      outcome: "completed",
      summary: "",
      visited: ["mail"],
    });
    render(<SimulateButton />);
    await userEvent.click(screen.getByRole("button", { name: /Simulate|Simular/ }));
    expect(await screen.findByText("Send invoice")).toBeTruthy();
    expect(screen.getByText(/ana@example.com/)).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith("simulate_workflow", expect.objectContaining({ graph: expect.anything() }));
  });

  it("shows why a workflow cannot be simulated", async () => {
    invoke.mockRejectedValueOnce("It cannot be simulated without doing real work: 'Team' (swarm)");
    render(<SimulateButton />);
    await userEvent.click(screen.getByRole("button", { name: /Simulate|Simular/ }));
    expect((await screen.findByRole("alert")).textContent).toContain("'Team'");
  });
});
