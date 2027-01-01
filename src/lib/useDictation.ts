import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "./bridge";
import { MicrophoneError, startRecording, type MicrophoneProblem, type Recording } from "./microphone";

export interface SpeechStatus {
  runtimeInstalled: boolean;
  modelInstalled: boolean;
  repoId: string;
  revision: string;
  files: { filename: string; sizeBytes: number }[];
}

export type DictationPhase = "idle" | "starting" | "recording" | "transcribing";
export type DictationProblem = { kind: MicrophoneProblem | "silence" | "transcription"; detail: string };

/** The backend takes recordings of up to five minutes. */
export const MAX_SECONDS = 300;

/** Records the microphone and hands over what was said as text. */
export function useDictation(onText: (text: string) => void) {
  const [phase, setPhase] = useState<DictationPhase>("idle");
  const [seconds, setSeconds] = useState(0);
  const [levels, setLevels] = useState<number[]>([]);
  const [problem, setProblem] = useState<DictationProblem | null>(null);
  // What is said belongs to the chat where the recording started, whatever is open when it ends.
  const deliver = useRef(onText);
  /** What is missing to dictate; null when nothing is known to be. */
  const [setup, setSetup] = useState<SpeechStatus | null>(null);
  const recording = useRef<Recording | null>(null);
  // Discarding moves this on, so whatever was still under way arrives to nobody.
  const attempt = useRef(0);

  /** The transcription under way, so it can be cancelled. */
  const transcription = useRef<string | null>(null);

  const abandon = useCallback(() => {
    attempt.current += 1;
    recording.current?.discard();
    recording.current = null;
    // Left running, it would keep the processor busy and the next dictation waiting.
    if (transcription.current) invoke("cancel_transcription", { id: transcription.current }).catch(() => {});
    transcription.current = null;
  }, []);

  const discard = useCallback(() => {
    abandon();
    setPhase("idle");
    setLevels([]);
  }, [abandon]);

  const start = async () => {
    const current = ++attempt.current;
    deliver.current = onText;
    setProblem(null);
    setSetup(null);
    setSeconds(0);
    setLevels([]);
    setPhase("starting");
    try {
      const status = await invoke<SpeechStatus>("speech_status");
      if (attempt.current !== current) return;
      if (!status.runtimeInstalled || !status.modelInstalled) {
        setSetup(status);
        setPhase("idle");
        return;
      }
      const started = await startRecording((level) => {
        if (attempt.current !== current || !recording.current) return;
        setLevels((previous) => [...previous.slice(-23), level]);
      });
      if (attempt.current !== current) {
        started.discard();
        return;
      }
      recording.current = started;
      setPhase("recording");
    } catch (error) {
      if (attempt.current !== current) return;
      const detail = error instanceof Error ? error.message : String(error);
      setProblem({ kind: error instanceof MicrophoneError ? error.problem : "failed", detail });
      setPhase("idle");
    }
  };

  const stop = async () => {
    const ended = recording.current;
    if (!ended) return;
    const current = attempt.current;
    recording.current = null;
    setLevels([]);
    setPhase("transcribing");
    try {
      const audioBase64 = await ended.finish();
      if (attempt.current !== current) return;
      let text = "";
      if (audioBase64) {
        const id = crypto.randomUUID();
        transcription.current = id;
        text = await invoke<string>("transcribe_audio", { audioBase64, id });
      }
      if (attempt.current !== current) return;
      if (text) deliver.current(text);
      else setProblem({ kind: "silence", detail: "" });
    } catch (error) {
      if (attempt.current !== current) return;
      setProblem({ kind: "transcription", detail: error instanceof Error ? error.message : String(error) });
    }
    transcription.current = null;
    setPhase("idle");
  };

  useEffect(() => {
    if (phase !== "recording") return;
    const startedAt = Date.now();
    const timer = window.setInterval(() => setSeconds(Math.floor((Date.now() - startedAt) / 1000)), 250);
    return () => window.clearInterval(timer);
  }, [phase]);

  const stopRef = useRef(stop);
  useEffect(() => { stopRef.current = stop; });
  useEffect(() => {
    if (phase === "recording" && seconds >= MAX_SECONDS) void stopRef.current();
  }, [phase, seconds]);

  // Leaving the chat turns the microphone off.
  useEffect(() => abandon, [abandon]);

  // Installing what was missing changes the answer.
  const waiting = setup !== null;
  useEffect(() => {
    if (!waiting) return;
    let gone = false;
    const refresh = () => {
      invoke<SpeechStatus>("speech_status").then((status) => { if (!gone) setSetup(status); }).catch(() => {});
    };
    window.addEventListener("loors:models-changed", refresh);
    return () => {
      gone = true;
      window.removeEventListener("loors:models-changed", refresh);
    };
  }, [waiting]);

  const dismiss = useCallback(() => {
    setProblem(null);
    setSetup(null);
  }, []);

  return { phase, seconds, levels, problem, setup, start, stop, discard, dismiss };
}
