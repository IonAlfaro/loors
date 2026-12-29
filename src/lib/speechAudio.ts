/** The rate speech models listen at. */
export const SPEECH_RATE = 16000;

/** Lowers the sample rate by averaging, which also takes out what the new rate cannot hold. */
export function toSpeechRate(samples: Float32Array, rate: number): Float32Array {
  if (rate <= SPEECH_RATE) return samples;
  const step = rate / SPEECH_RATE;
  const out = new Float32Array(Math.floor(samples.length / step));
  for (let i = 0; i < out.length; i++) {
    const start = Math.floor(i * step);
    const end = Math.max(start + 1, Math.floor((i + 1) * step));
    let sum = 0;
    for (let j = start; j < end; j++) sum += samples[j];
    out[i] = sum / (end - start);
  }
  return out;
}

export function joinBlocks(blocks: Float32Array[]): Float32Array {
  const out = new Float32Array(blocks.reduce((total, block) => total + block.length, 0));
  let offset = 0;
  for (const block of blocks) {
    out.set(block, offset);
    offset += block.length;
  }
  return out;
}

/** True when nothing was recorded: a muted microphone, or the wrong one. */
export function isSilent(samples: Float32Array): boolean {
  return !samples.some((sample) => Math.abs(sample) > 0.002);
}

/** A mono 16-bit WAV file. */
export function encodeWav(samples: Float32Array, rate: number): Uint8Array {
  const bytes = new Uint8Array(44 + samples.length * 2);
  const view = new DataView(bytes.buffer);
  const text = (at: number, value: string) => {
    for (let i = 0; i < value.length; i++) view.setUint8(at + i, value.charCodeAt(i));
  };
  text(0, "RIFF");
  view.setUint32(4, bytes.length - 8, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // channels
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, samples.length * 2, true);
  samples.forEach((sample, i) => {
    view.setInt16(44 + i * 2, Math.round(Math.max(-1, Math.min(1, sample)) * 32767), true);
  });
  return bytes;
}

export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/** Puts dictated text in place of the selection, with a space wherever it would touch a word. */
export function insertDictation(value: string, start: number, end: number, dictated: string): { value: string; caret: number } {
  const before = value.slice(0, start);
  const after = value.slice(end);
  const lead = before && !/[\s([{«“"'¿¡/]$/.test(before) ? " " : "";
  const trail = after && !/^[\s.,;:!?)\]}»”"']/.test(after) ? " " : "";
  const head = before + lead + dictated;
  return { value: head + trail + after, caret: head.length };
}
