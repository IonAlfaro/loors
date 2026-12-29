import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { McpSettingsPanel } from "../../src/components/McpSettingsPanel";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({ ...(await original<object>()), invoke }));

const files = { id: "files", name: "files", enabled: true, command: "npx", args: [], env: {}, allowedTools: [] };

async function addServer(name: string) {
  await userEvent.click(await screen.findByRole("button", { name: /^(Add server|Añadir servidor)$/ }));
  await userEvent.type(screen.getByPlaceholderText("filesystem"), `${name}{Enter}`);
}
const saves = () => invoke.mock.calls.filter(([command]) => command === "save_mcp_servers");

describe("McpSettingsPanel", () => {
  let readings: (() => unknown)[];
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockImplementation(async (command: string) => (command === "get_mcp_servers" ? readings.shift()?.() ?? [files] : undefined));
  });
  const fails = () => { throw new Error("offline"); };

  it("adds to the stored servers when the list did not load at first", async () => {
    readings = [fails];
    render(<McpSettingsPanel />);
    await screen.findByText(/offline/);
    await addServer("web");
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(saves()[0][1].servers.map((server: { name: string }) => server.name)).toEqual(["files", "web"]);
  });

  it("saves nothing while the stored servers cannot be read", async () => {
    readings = [fails, fails];
    render(<McpSettingsPanel />);
    await screen.findByText(/offline/);
    await addServer("web");
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    expect(saves()).toHaveLength(0);
  });
});
