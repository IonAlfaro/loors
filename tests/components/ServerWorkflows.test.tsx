import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ServerWorkflows } from "../../src/components/ServerWorkflows";

const serverCall = vi.fn(async (_server: string, command: string, _args?: object) =>
  command === "list_deployments"
    ? [{
        id: "report", name: "Report", state: "active", workflowName: "Report", titles: {}, activeVersion: 2,
        versions: [2, 1].map((version) => ({ version, note: "", publishedBy: "ana", publishedAt: 0 })),
      }]
    : [],
);
vi.mock("../../src/components/serverCall", () => ({
  serverCall: (server: string, command: string, args?: object) => serverCall(server, command, args),
}));

describe("ServerWorkflows", () => {
  it("changes the running version only after confirming", async () => {
    render(<ServerWorkflows serverId="prod" />);
    const select = await screen.findByRole<HTMLSelectElement>("combobox", { name: /^(Active version|Versión activa)$/ });
    const activations = () => serverCall.mock.calls.filter(([, command]) => command === "activate_deployment");

    await userEvent.selectOptions(select, "1");
    await userEvent.click(screen.getByRole("button", { name: /^(Cancel|Cancelar)$/ }));
    expect(activations()).toHaveLength(0);
    expect(select.value).toBe("2");

    await userEvent.selectOptions(select, "1");
    await userEvent.click(screen.getByRole("button", { name: /v1/ }));
    expect(activations()).toEqual([["prod", "activate_deployment", { id: "report", version: 1 }]]);
  });
});
