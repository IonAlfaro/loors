import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { SimulateButton } from "../../src/components/SimulateButton";
import { describeStep, stepText } from "../../src/lib/simulation";
import { useGraphStore } from "../../src/store/useGraphStore";

const invoke = vi.fn();
vi.mock("../../src/lib/bridge", () => ({ invoke: (...args: unknown[]) => invoke(...args), isTauriDesktop: () => true }));

const step = (kind: string, summary: Record<string, unknown>) => ({ nodeId: kind, title: `Step ${kind}`, kind, summary, port: "ok" });

/** Puts steps of these kinds on the canvas. */
const canvas = (...kinds: string[]) => useGraphStore.setState({
  nodes: kinds.map((kind) => ({ id: kind, type: "loorsNode", position: { x: 0, y: 0 }, data: { kind, title: kind, status: "idle", config: {} } })) as never,
});

async function simulate() {
  render(<SimulateButton />);
  await userEvent.click(screen.getByRole("button", { name: /Simul/ }));
}

describe("SimulateButton", () => {
  beforeEach(() => {
    invoke.mockReset();
    useGraphStore.setState({ locale: "en" });
    canvas("agent", "email");
  });

  it("says in plain words what each step would have done", async () => {
    invoke.mockResolvedValueOnce({
      calls: [step("email", { to: "ana@example.com", subject: "Invoice 12", message: "Hello Ana" })],
      outcome: "completed", summary: "", visited: ["email"],
    });
    await simulate();
    expect(await screen.findByText("Would send an email to ana@example.com with the subject “Invoice 12”")).toBeTruthy();
    expect(screen.getByText("The workflow reaches the end.")).toBeTruthy();
    expect(screen.getByText("Hello Ana")).toBeTruthy();
    expect(screen.queryByText(/Model steps answer empty/)).toBeNull();
    expect(invoke).toHaveBeenCalledWith("simulate_workflow", expect.objectContaining({ graph: expect.anything() }));
  });

  it("warns, in Spanish too, that model steps answer empty", async () => {
    useGraphStore.setState({ locale: "es" });
    invoke.mockResolvedValueOnce({
      calls: [step("agent", {}), step("email", {})], outcome: "completed", summary: "", visited: [],
    });
    await simulate();
    expect(await screen.findByText("Enviaría un correo a (sin destinatario todavía)")).toBeTruthy();
    expect(screen.getByText(/Los pasos con modelo responden vacío/)).toBeTruthy();
  });

  it("shows why a workflow cannot be simulated", async () => {
    invoke.mockRejectedValueOnce("It cannot be simulated without doing real work: 'Team' (swarm)");
    await simulate();
    expect((await screen.findByRole("alert")).textContent).toContain("'Team'");
  });

  it("is only there when the workflow does something a simulation can hold back", () => {
    const { rerender } = render(<SimulateButton />);
    const shown = (...kinds: string[]) => {
      canvas(...kinds);
      rerender(<SimulateButton />);
      return screen.queryByRole("button") !== null;
    };
    expect(shown("task_input", "agent", "output")).toBe(false);
    expect(shown("task_input", "agent", "create_csv")).toBe(true);
    expect(shown("task_input", "verifier")).toBe(true);
    // The backend refuses it: a team's workers cannot be held back.
    expect(shown("swarm", "email")).toBe(false);
  });

  it("says what a step does according to its mode, and shows the text it would use", () => {
    const says = (kind: string, summary: Record<string, unknown>) => describeStep({ nodeId: "n", title: "n", port: "exec", kind, summary }, false);
    expect(says("git_checkpoint", { mode: "rollback" })).toBe("Would discard the uncommitted changes in Git");
    expect(says("git_checkpoint", {})).toBe("Would read the pending changes in Git");
    expect(says("email", { action: "fetch" })).toBe("Would read the incoming emails");
    expect(says("email", { action: "draft", to: "a@b.c" })).toBe("Would save a draft for a@b.c");
    expect(says("memory_file", { mode: "write", filePath: "LOG.md" })).toBe("Would overwrite the file: LOG.md");
    expect(says("cloud_file", { operation: "upload", path: "x.pdf" })).toBe("Would upload a file to the cloud: x.pdf");
    expect(stepText({ nodeId: "n", title: "n", port: "exec", kind: "notify", summary: { messageTemplate: "Hello" } })).toBe("Hello");
  });
});
