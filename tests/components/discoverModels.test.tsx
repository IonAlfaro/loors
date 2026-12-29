import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (original) => ({
  ...(await original<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { useModelsModalState } from "../../src/components/models/useModelsModalState";

type Answers = Record<string, (args: Record<string, unknown>) => unknown>;

function answer(answers: Answers) {
  invoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
    if (answers[cmd]) return answers[cmd](args);
    if (cmd === "scan_local_models" || cmd === "get_cloud_providers") return [];
    return null;
  });
}

const open = () => renderHook(() => useModelsModalState({ open: true, initialTab: "discover", onClose: () => {}, onNotice: () => {} }));
const searches = () => invoke.mock.calls.filter(([cmd]) => cmd === "search_hf_models").length;
const settle = () => act(() => new Promise((resolve) => setTimeout(resolve, 50)));

describe("Discover models", () => {
  beforeEach(() => invoke.mockReset());

  it("searches once by itself, even when nothing is found or the network fails", async () => {
    answer({ search_hf_models: () => [] });
    const empty = open();
    await settle();
    expect(searches()).toBe(1);
    act(() => empty.result.current.setQuery("q"));
    await settle();
    expect(searches()).toBe(1);
    empty.unmount();

    invoke.mockReset();
    answer({ search_hf_models: () => { throw "offline"; } });
    const failing = open();
    await settle();
    expect(searches()).toBe(1);
    expect(failing.result.current.error).toBe("offline");
  });

  it("shows the files of the repository chosen last, whatever arrives first", async () => {
    const pending: Record<string, (files: unknown) => void> = {};
    answer({
      search_hf_models: () => [],
      list_hf_gguf_files: ({ repoId }) => new Promise((resolve) => { pending[String(repoId)] = resolve; }),
    });
    const { result } = open();
    await settle();
    act(() => { void result.current.openRepoFiles("a/slow"); });
    act(() => { void result.current.openRepoFiles("b/fast"); });
    await waitFor(() => expect(Object.keys(pending)).toHaveLength(2));
    const file = (filename: string) => [{ filename, size_bytes: 1, download_url: "" }];
    await act(async () => pending["b/fast"](file("fast.gguf")));
    await act(async () => pending["a/slow"](file("slow.gguf")));
    expect(result.current.selectedRepo).toBe("b/fast");
    expect(result.current.ggufFiles.map((f) => f.filename)).toEqual(["fast.gguf"]);
    expect(result.current.loadingFiles).toBe(false);
  });
});
