import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DownloadsButton } from "../../src/components/DownloadsButton";
import { useGraphStore } from "../../src/store/useGraphStore";

const invoke = vi.fn();
vi.mock("../../src/lib/bridge", async (original) => ({
  ...(await original<typeof import("../../src/lib/bridge")>()),
  invoke: (...args: unknown[]) => invoke(...args),
}));

const pending = (filename: string, stage: string) => ({
  repo_id: "owner/model-GGUF", filename, downloaded_bytes: 400, total_bytes: 1000, percent: 40,
  speed_bps: null, saved_path: null, stage, message: "",
});

/** Answers each backend command; a download never ends unless the test says so. */
function backend(answers: Record<string, unknown>) {
  invoke.mockImplementation((command: string) =>
    command in answers ? Promise.resolve(answers[command]) : new Promise(() => {}));
}
const started = () => invoke.mock.calls.filter(([command]) => command === "download_hf_model").map(([, args]) => args.filename);

describe("DownloadsButton", () => {
  beforeEach(() => {
    invoke.mockReset();
    useGraphStore.setState({ modelDownloads: {}, locale: "en" });
  });

  it("continues interrupted downloads on start and leaves paused ones waiting", async () => {
    backend({ list_pending_model_downloads: [pending("a-Q4.gguf", "interrupted"), pending("b-Q4.gguf", "paused")] });
    render(<DownloadsButton />);
    await useGraphStore.getState().restoreModelDownloads();
    await useGraphStore.getState().restoreModelDownloads();
    expect(started()).toEqual(["a-Q4.gguf"]);
    // Still at 40%: the bar does not go back to zero while the partial file is checked.
    expect(await screen.findByRole("button", { name: /Downloads · 40%/ })).toBeTruthy();
  });

  it("starts again a download paused in an earlier session", async () => {
    backend({ list_pending_model_downloads: [pending("b-Q4.gguf", "paused")], resume_model_download: false });
    render(<DownloadsButton />);
    await useGraphStore.getState().restoreModelDownloads();
    await userEvent.click(screen.getByRole("button", { name: /paused/ }));
    await userEvent.click(screen.getByTitle("Resume download"));
    await waitFor(() => expect(started()).toEqual(["b-Q4.gguf"]));
  });

  it("removes a download cancelled before it was started again", async () => {
    backend({ list_pending_model_downloads: [pending("b-Q4.gguf", "paused")], cancel_model_download: false });
    render(<DownloadsButton />);
    await useGraphStore.getState().restoreModelDownloads();
    await userEvent.click(screen.getByRole("button", { name: /paused/ }));
    await userEvent.click(screen.getByTitle("Cancel download"));
    expect(await screen.findByText(/Nothing here yet/)).toBeTruthy();
  });
});
