import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { DiagnosticsPanel } from "../../src/components/DiagnosticsPanel";

const LINES = [
  "1796807864.080 ERROR [webview] Unhandled webview error :0",
  "1796807864.085 ERROR [webview] Unhandled webview error :0",
  "1796807864.092 ERROR [webview] Unhandled webview error :0",
  "1796807938.603 INFO [inference] Model stage: unloaded",
  "1796807973.085 WARN [runtime] Update check timed out",
];

describe("DiagnosticsPanel", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue([false, LINES]);
  });

  it("groups repeated events and counts levels", async () => {
    render(<DiagnosticsPanel spanish={false} />);
    await screen.findByText("Model stage: unloaded");
    expect(screen.getByText("×3")).toBeTruthy();
    expect(screen.getByRole("button", { name: /error/i }).textContent).toContain("3");
    expect(screen.getByText(/3 rows · 5 events/)).toBeTruthy();
  });

  it("filters by level, source and text, and can clear the filters", async () => {
    const user = userEvent.setup();
    render(<DiagnosticsPanel spanish={false} />);
    await screen.findByText("Model stage: unloaded");

    await user.click(screen.getByRole("button", { name: /error/i }));
    expect(screen.queryByText(/Unhandled webview error/)).toBeNull();
    expect(screen.getByText("Model stage: unloaded")).toBeTruthy();

    await user.type(screen.getByRole("searchbox"), "timed out");
    await waitFor(() => expect(screen.queryByText("Model stage: unloaded")).toBeNull());
    expect(screen.getByText("Update check timed out")).toBeTruthy();

    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByText("Model stage: unloaded")).toBeTruthy();
    expect(screen.getByText(/Unhandled webview error/)).toBeTruthy();

    await user.selectOptions(screen.getByLabelText("Source"), "runtime");
    expect(screen.queryByText("Model stage: unloaded")).toBeNull();
    expect(screen.getByText("Update check timed out")).toBeTruthy();
  });

  it("shows an empty state when nothing matches", async () => {
    const user = userEvent.setup();
    render(<DiagnosticsPanel spanish={false} />);
    await screen.findByText("Model stage: unloaded");
    await user.type(screen.getByRole("searchbox"), "no-such-text");
    expect(await screen.findByText("No events match the filters.")).toBeTruthy();
  });
});
