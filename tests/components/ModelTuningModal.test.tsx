import { beforeEach, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../src/lib/bridge", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../src/lib/bridge")>()),
  invoke,
}));

import { diagnosticReason } from "../../src/lib/bridge";
import { ModelTuningModal } from "../../src/components/ModelTuningModal";
import { explainLoadFailure } from "../../src/components/modelTuning/loadFailure";
import { DEFAULT_PROFILE } from "../../src/components/modelTuning/useModelTuningState";
import { useGraphStore } from "../../src/store/useGraphStore";

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_model_profile") return { ...DEFAULT_PROFILE };
    if (command === "scan_local_models") return [];
    if (command === "runtime_memory_sample") return { modelPath: "/models/a.gguf" };
    if (command === "reload_model_with_profile") throw new Error("llama-server exited\nunsupported cache type");
    return null;
  });
});

it("keeps the settings that were tried and says why the model did not load", async () => {
  const user = userEvent.setup();
  render(<ModelTuningModal />);
  useGraphStore.getState().openTuningModal("/models/a.gguf");
  const compressed = await screen.findByRole("radio", { name: /q8/i });
  await waitFor(() => expect((compressed as HTMLButtonElement).disabled).toBe(false));
  await user.click(compressed);
  await user.click(screen.getByRole("button", { name: /reload|recargar/i }));

  expect((await screen.findByRole("alert")).textContent).toContain("unsupported cache type");
  await waitFor(() => expect(screen.getByRole("radio", { name: /q8/i }).getAttribute("aria-checked")).toBe("true"));
  const tried = invoke.mock.calls.find(([command]) => command === "reload_model_with_profile")?.[1];
  expect(tried.profile.cacheTypeK).toBe("q8_0");
});

async function reloadThat(outcome: Promise<unknown>, contextSize = 65536) {
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_model_profile") return { ...DEFAULT_PROFILE, contextSize };
    if (command === "scan_local_models") return [];
    if (command === "runtime_memory_sample") return { modelPath: "/models/a.gguf" };
    if (command === "reload_model_with_profile") return outcome;
    return null;
  });
  useGraphStore.getState().openTuningModal(null);
  render(<ModelTuningModal />);
  act(() => useGraphStore.getState().openTuningModal("/models/a.gguf"));
  const button = await screen.findByRole("button", { name: /reload|recargar/i });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  await userEvent.click(button);
}

const OOM = "llama-server exited unexpectedly (code Some(1)).\nPossible GPU memory exhaustion. Try fewer GPU layers.\nPrevious model restored.";

it("stays open while loading, explains a lack of memory and offers a smaller context", async () => {
  let fail!: (error: string) => void;
  await reloadThat(new Promise((_, reject) => { fail = reject; }));
  expect(screen.getByRole("dialog", { hidden: true })).toBeTruthy();
  expect(screen.getByRole("status").textContent).toMatch(/loading|cargando/i);

  await act(async () => fail(OOM));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toMatch(/not enough memory|no hay memoria/i);
  expect(alert.textContent).toMatch(/running again|vuelve a estar en marcha/i);
  await userEvent.click(screen.getByRole("button", { name: /32[.,\s]?768/ }));
  await userEvent.click(screen.getByRole("button", { name: /reload|recargar/i }));
  const calls = invoke.mock.calls.filter(([command]) => command === "reload_model_with_profile");
  expect(calls[1][1].profile.contextSize).toBe(32768);
});

it("comes back with the reason when it was closed during the load", async () => {
  let fail!: (error: string) => void;
  await reloadThat(new Promise((_, reject) => { fail = reject; }));
  act(() => useGraphStore.getState().openTuningModal(null));
  expect(screen.queryByRole("dialog", { hidden: true })).toBeNull();
  await act(async () => fail(OOM));
  expect((await screen.findByRole("alert")).textContent).toMatch(/not enough memory|no hay memoria/i);
});

it("closes once the model has loaded", async () => {
  await reloadThat(Promise.resolve(null));
  await waitFor(() => expect(useGraphStore.getState().tuningModalModelPath).toBeNull());
});

it("tells a lack of memory from other failures, and what became of the previous model", () => {
  expect(explainLoadFailure("unknown argument\nCould not restore previous model: out of memory"))
    .toMatchObject({ kind: "other", previous: "lost" });
  expect(explainLoadFailure(new Error("vk::Device::allocateMemory: ErrorOutOfDeviceMemory")).kind).toBe("memory");
  expect(explainLoadFailure("Model loaded, but profile was not saved: disk full"))
    .toMatchObject({ kind: "unsaved", previous: null });
});

it("logs the end of a long error, where the cause is", () => {
  const reason = diagnosticReason(`exited ${"x ".repeat(2000)} out of memory in /home/ana/m`);
  expect(reason.startsWith("exited")).toBe(true);
  expect(reason.endsWith("out of memory in <home>/m")).toBe(true);
});

it("does not offer the speech model to chat with", async () => {
  const file = (name: string, is_projector = false) => ({ name, path: `/models/${name}`, size_mb: 1, is_projector });
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_model_profile") return { ...DEFAULT_PROFILE };
    if (command === "scan_local_models") {
      return [file("a-Q4_K_M.gguf"), file("b-Q4_K_M.gguf"), file("Qwen3-ASR-0.6B-Q8_0.gguf"), file("mmproj-Qwen3-ASR-0.6B-Q8_0.gguf", true)];
    }
    return null;
  });
  useGraphStore.getState().openTuningModal(null);
  render(<ModelTuningModal />);
  act(() => useGraphStore.getState().openTuningModal("/models/a-Q4_K_M.gguf"));
  const picker = await screen.findByRole("combobox", { name: /^(model|modelo)$/i });
  expect(picker.querySelectorAll("option")).toHaveLength(2);
  expect(document.body.textContent).not.toContain("Qwen3-ASR");
});

it("offers only Save when the edited model is not loaded", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_model_profile") return { ...DEFAULT_PROFILE };
    if (command === "scan_local_models") return [];
    if (command === "runtime_memory_sample") return { modelPath: "/models/other.gguf" };
    return null;
  });
  useGraphStore.getState().openTuningModal(null);
  render(<ModelTuningModal />);
  act(() => useGraphStore.getState().openTuningModal("/models/a.gguf"));
  const save = await screen.findByRole("button", { name: /^(save|guardar)$/i });
  await waitFor(() => expect((save as HTMLButtonElement).disabled).toBe(false));
  expect(screen.queryByRole("button", { name: /reload|recargar/i })).toBeNull();
});
