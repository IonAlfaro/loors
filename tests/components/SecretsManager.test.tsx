import { beforeEach, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({
  ...(await original<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { SecretsManager } from "../../src/components/SecretsManager";
import { useGraphStore } from "../../src/store/useGraphStore";

beforeEach(() => {
  useGraphStore.setState({ locale: "en" });
  invoke.mockReset().mockResolvedValue([]);
});

it("keeps the form closed until a secret is added", async () => {
  const user = userEvent.setup();
  render(<SecretsManager />);
  await screen.findByText("No secrets saved yet.");
  expect(screen.queryByLabelText("Secret value")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Add secret" }));
  await user.type(screen.getByLabelText("Secret name"), "smtp");
  await user.type(screen.getByLabelText("Secret value"), "password");
  expect(screen.getByText("${secret:smtp}")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Save secret" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_secret", {
    name: "smtp", value: "password", overwrite: false,
  }));
  await waitFor(() => expect(screen.queryByLabelText("Secret value")).toBeNull());
});
