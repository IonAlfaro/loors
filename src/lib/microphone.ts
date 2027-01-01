import { invoke, isTauriDesktop } from "./bridge";
import { encodeWav, isSilent, joinBlocks, SPEECH_RATE, toBase64, toSpeechRate } from "./speechAudio";

export type MicrophoneProblem = "insecure" | "unsupported" | "denied" | "missing" | "failed";

export class MicrophoneError extends Error {
  readonly problem: MicrophoneProblem;
  constructor(problem: MicrophoneProblem, detail = "") {
    super(detail || problem);
    this.problem = problem;
  }
}

export interface Recording {
  /** Ends the recording and returns it as a base64 WAV, or null when there was only silence. */
  finish: () => string | null | Promise<string | null>;
  /** Ends the recording and forgets it. */
  discard: () => void;
}

function problemOf(error: unknown): MicrophoneProblem {
  const name = error instanceof Error ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") return "denied";
  if (name === "NotFoundError" || name === "OverconstrainedError") return "missing";
  return "failed";
}

/** Maps RMS amplitude to a perceptual meter from silence to loud speech. */
export function microphoneLevel(rms: number): number {
  if (!Number.isFinite(rms) || rms <= 0) return 0;
  return Math.max(0, Math.min(1, (20 * Math.log10(rms) + 60) / 45));
}

/** Starts recording; the microphone is released as soon as the recording ends. */
export async function startRecording(onLevel?: (level: number) => void): Promise<Recording> {
  // WebKitGTK depends on system GStreamer plugins for microphone capture.
  // Linux desktop can use the system PulseAudio/PipeWire service directly.
  if (isTauriDesktop() && /Linux/i.test(navigator.userAgent)) {
    const id = crypto.randomUUID();
    try {
      await invoke("start_native_microphone", { id });
    } catch (error) {
      throw new MicrophoneError("failed", String(error));
    }
    let ended = false;
    let polling = false;
    const timer = onLevel ? window.setInterval(() => {
      if (polling || ended) return;
      polling = true;
      void invoke<number>("native_microphone_level", { id })
        .then((rms) => { if (!ended) onLevel(microphoneLevel(rms)); })
        .catch(() => {})
        .finally(() => { polling = false; });
    }, 80) : null;
    const finish = async (discard: boolean) => {
      if (ended) return null;
      ended = true;
      if (timer !== null) window.clearInterval(timer);
      const audio = await invoke<string>("finish_native_microphone", { id, discard });
      return audio || null;
    };
    return {
      finish: () => finish(false),
      discard: () => { void finish(true).catch(() => {}); },
    };
  }

  if (!window.isSecureContext) throw new MicrophoneError("insecure");
  if (!navigator.mediaDevices?.getUserMedia || typeof AudioWorkletNode === "undefined") {
    throw new MicrophoneError("unsupported");
  }
  let stream: MediaStream | null = null;
  let context: AudioContext | null = null;
  const release = () => {
    stream?.getTracks().forEach((track) => track.stop());
    if (context && context.state !== "closed") void context.close().catch(() => {});
  };
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    context = new AudioContext();
    await context.audioWorklet.addModule("/mic-recorder.js");
    await context.resume();
    const rate = context.sampleRate;
    const blocks: Float32Array[] = [];
    const recorder = new AudioWorkletNode(context, "mic-recorder");
    let lastLevelAt = 0;
    let peakRms = 0;
    recorder.port.onmessage = (event: MessageEvent<Float32Array>) => {
      const samples = event.data;
      blocks.push(samples);
      const now = performance.now();
      if (onLevel) {
        let power = 0;
        for (const sample of samples) power += sample * sample;
        peakRms = Math.max(peakRms, Math.sqrt(power / samples.length));
        if (now - lastLevelAt >= 80) {
          onLevel(microphoneLevel(peakRms));
          peakRms = 0;
          lastLevelAt = now;
        }
      }
    };
    context.createMediaStreamSource(stream).connect(recorder);
    // It plays nothing; without an output some browsers never run it.
    recorder.connect(context.destination);
    return {
      finish: () => {
        release();
        const samples = joinBlocks(blocks);
        if (isSilent(samples)) return null;
        return toBase64(encodeWav(toSpeechRate(samples, rate), Math.min(rate, SPEECH_RATE)));
      },
      discard: release,
    };
  } catch (error) {
    release();
    throw new MicrophoneError(problemOf(error), error instanceof Error ? error.message : String(error));
  }
}
