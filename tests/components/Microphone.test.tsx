import { afterEach, describe, expect, it, vi } from "vitest";

const bridge = vi.hoisted(() => ({ invoke: vi.fn(), isTauriDesktop: vi.fn(() => true) }));
vi.mock("../../src/lib/bridge", () => bridge);
import { MicrophoneError, microphoneLevel, startRecording } from "../../src/lib/microphone";

describe("Linux desktop microphone", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    bridge.invoke.mockReset();
  });

  it("captures through the native service and returns the WAV once", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Linux");
    bridge.invoke.mockResolvedValueOnce(undefined).mockResolvedValueOnce("wav-data");
    const recording = await startRecording();
    const id = bridge.invoke.mock.calls[0][1].id;
    expect(bridge.invoke).toHaveBeenCalledWith("start_native_microphone", { id });
    expect(await recording.finish()).toBe("wav-data");
    recording.discard();
    expect(bridge.invoke).toHaveBeenCalledTimes(2);
    expect(bridge.invoke).toHaveBeenLastCalledWith("finish_native_microphone", { id, discard: false });
  });

  it("reports the real input level and stops polling when recording ends", async () => {
    vi.useFakeTimers();
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Linux");
    bridge.invoke.mockResolvedValueOnce(undefined).mockResolvedValueOnce(0.01).mockResolvedValueOnce("");
    const onLevel = vi.fn();
    const recording = await startRecording(onLevel);
    await vi.advanceTimersByTimeAsync(80);
    expect(onLevel).toHaveBeenCalledWith(microphoneLevel(0.01));
    expect(microphoneLevel(0)).toBe(0);
    await recording.finish();
    await vi.advanceTimersByTimeAsync(400);
    expect(bridge.invoke).toHaveBeenCalledTimes(3);
  });

  it("reports a native device error", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Linux");
    bridge.invoke.mockRejectedValueOnce("Device unavailable");
    await expect(startRecording()).rejects.toMatchObject({
      problem: "failed", message: "Device unavailable",
    } satisfies Partial<MicrophoneError>);
  });

  it("releases capture on discard", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Linux");
    bridge.invoke.mockResolvedValue("");
    const recording = await startRecording();
    const id = bridge.invoke.mock.calls[0][1].id;
    recording.discard();
    expect(bridge.invoke).toHaveBeenLastCalledWith("finish_native_microphone", { id, discard: true });
  });
});
