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
  finish: () => string | null;
  /** Ends the recording and forgets it. */
  discard: () => void;
}

function problemOf(error: unknown): MicrophoneProblem {
  const name = error instanceof Error ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") return "denied";
  if (name === "NotFoundError" || name === "OverconstrainedError") return "missing";
  return "failed";
}

/** Starts recording; the microphone is released as soon as the recording ends. */
export async function startRecording(): Promise<Recording> {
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
    recorder.port.onmessage = (event: MessageEvent<Float32Array>) => { blocks.push(event.data); };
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
