import { useRef, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DictationButton } from "../../src/components/DictationButton";
import { MicrophoneError } from "../../src/lib/microphone";
import { useGraphStore } from "../../src/store/useGraphStore";

const invoke = vi.fn();
vi.mock("../../src/lib/bridge", async (original) => ({
  ...(await original<typeof import("../../src/lib/bridge")>()),
  invoke: (...args: unknown[]) => invoke(...args),
}));
const startRecording = vi.fn();
vi.mock("../../src/lib/microphone", async (original) => ({
  ...(await original<typeof import("../../src/lib/microphone")>()),
  startRecording: (...args: unknown[]) => startRecording(...args),
}));

const status = (modelInstalled: boolean, runtimeInstalled = true) => ({
  runtimeInstalled, modelInstalled, repoId: "org/speech", revision: "abc",
  files: [{ filename: "mmproj-s.gguf", sizeBytes: 200 }, { filename: "s.gguf", sizeBytes: 800 }],
});

function backend(answers: Record<string, unknown>) {
  invoke.mockImplementation((command: string) =>
    command in answers ? Promise.resolve(answers[command]) : new Promise(() => {}));
}

function Chat({ initial = "" }: { initial?: string }) {
  const [value, setValue] = useState(initial);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  return (
    <>
      <textarea ref={inputRef} value={value} onChange={(e) => setValue(e.target.value)} />
      <DictationButton buttonClass="b" inputRef={inputRef} onDictated={setValue} />
    </>
  );
}

const box = () => screen.getByRole<HTMLTextAreaElement>("textbox");
const press = (name: string) => userEvent.click(screen.getByRole("button", { name }));

describe("DictationButton", () => {
  const recording = { finish: vi.fn(), discard: vi.fn() };
  beforeEach(() => {
    invoke.mockReset();
    startRecording.mockReset().mockResolvedValue(recording);
    recording.finish.mockReset().mockReturnValue("UklGRg==");
    recording.discard.mockReset();
    useGraphStore.setState({ modelDownloads: {}, locale: "en" });
  });

  it("shows the live microphone level only while recording", async () => {
    backend({ speech_status: status(true), transcribe_audio: "hello" });
    render(<Chat />);
    expect(screen.queryByRole("meter")).toBeNull();
    await press("Dictate");
    const meter = await screen.findByRole("meter", { name: "Microphone audio level" });
    const onLevel = startRecording.mock.calls[0][0] as (level: number) => void;
    act(() => onLevel(0.7));
    expect(meter.getAttribute("aria-valuenow")).toBe("70");
    await press("Stop and write it down");
    await waitFor(() => expect(screen.queryByRole("meter")).toBeNull());
  });

  it("writes what was said into the message without sending it", async () => {
    backend({ speech_status: status(true), transcribe_audio: "the tests" });
    render(<Chat initial="Fix" />);
    await press("Dictate");
    await screen.findByRole("timer");
    await press("Stop and write it down");
    await waitFor(() => expect(box().value).toBe("Fix the tests"));
    expect(invoke).toHaveBeenCalledWith("transcribe_audio", { audioBase64: "UklGRg==", id: expect.any(String) });
    expect(screen.getByRole("button", { name: "Dictate" })).toBeTruthy();
  });

  it("writes at the caret when the text box was in use", async () => {
    backend({ speech_status: status(true), transcribe_audio: "Please" });
    render(<Chat initial="fix it" />);
    await userEvent.click(box());
    box().setSelectionRange(0, 0);
    await press("Dictate");
    await screen.findByRole("timer");
    await press("Stop and write it down");
    await waitFor(() => expect(box().value).toBe("Please fix it"));
  });

  it("delivers to the chat where the recording started", async () => {
    backend({ speech_status: status(true), transcribe_audio: "hello" });
    const first = vi.fn();
    const second = vi.fn();
    const inputRef = { current: null };
    const { rerender } = render(<DictationButton buttonClass="b" inputRef={inputRef} onDictated={first} />);
    await press("Dictate");
    await screen.findByRole("timer");
    rerender(<DictationButton buttonClass="b" inputRef={inputRef} onDictated={second} />);
    await press("Stop and write it down");
    await waitFor(() => expect(first).toHaveBeenCalledTimes(1));
    expect(second).not.toHaveBeenCalled();
  });

  it("forgets a discarded recording", async () => {
    backend({ speech_status: status(true) });
    render(<Chat />);
    await press("Dictate");
    await screen.findByRole("timer");
    await press("Discard the recording");
    expect(recording.discard).toHaveBeenCalled();
    expect(recording.finish).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Dictate" })).toBeTruthy();
  });

  it("cancels the transcription that is discarded or left behind", async () => {
    // transcribe_audio never answers here.
    backend({ speech_status: status(true), cancel_transcription: null });
    const { unmount } = render(<Chat />);
    const sent = (name: string) => invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args.id);
    for (const leave of [() => press("Discard the recording"), async () => unmount()]) {
      await press("Dictate");
      await screen.findByRole("timer");
      await press("Stop and write it down");
      await leave();
      expect(sent("cancel_transcription")).toEqual(sent("transcribe_audio"));
    }
    expect(new Set(sent("cancel_transcription")).size).toBe(2);
  });

  it("turns the microphone off when the chat closes", async () => {
    backend({ speech_status: status(true) });
    const { unmount } = render(<Chat />);
    await press("Dictate");
    await screen.findByRole("timer");
    unmount();
    expect(recording.discard).toHaveBeenCalled();
  });

  it("offers the speech model before touching the microphone", async () => {
    backend({ speech_status: status(false) });
    render(<Chat />);
    await press("Dictate");
    await press("Download (0.0 GB)");
    expect(startRecording).not.toHaveBeenCalled();
    expect(invoke.mock.calls.filter(([command]) => command === "download_hf_model").map(([, args]) => args)).toEqual([
      { repoId: "org/speech", filename: "mmproj-s.gguf", revision: "abc" },
      { repoId: "org/speech", filename: "s.gguf", revision: "abc" },
    ]);
    expect(await screen.findByText(/Downloading… 0%/)).toBeTruthy();
  });

  it("asks for the engine when there is none", async () => {
    backend({ speech_status: status(true, false) });
    render(<Chat />);
    await press("Dictate");
    expect(await screen.findByRole("button", { name: "Install the engine" })).toBeTruthy();
  });

  it("explains why it could not listen, and says so when nothing was heard", async () => {
    backend({ speech_status: status(true) });
    startRecording.mockRejectedValueOnce(new MicrophoneError("denied"));
    render(<Chat />);
    await press("Dictate");
    expect((await screen.findByRole("alert")).textContent).toMatch(/no permission/);
    await press("Dictate");
    expect(screen.queryByRole("alert")).toBeNull();
    recording.finish.mockReturnValue(null);
    await press("Dictate");
    await screen.findByRole("timer");
    await press("Stop and write it down");
    expect((await screen.findByRole("alert")).textContent).toMatch(/Nothing was heard/);
    expect(invoke.mock.calls.some(([command]) => command === "transcribe_audio")).toBe(false);
  });
});
