import assert from "node:assert/strict";
import { test } from "node:test";
import { encodeWav, insertDictation, isSilent, joinBlocks, toBase64, toSpeechRate } from "../src/lib/speechAudio.ts";
import { isAuxiliaryModel, isSpeechModel } from "../src/types/graph/models.ts";

test("a recording becomes a 16 kHz mono WAV of the same length", () => {
  const second = Float32Array.from({ length: 48000 }, (_, i) => Math.sin((2 * Math.PI * 440 * i) / 48000) / 2);
  const samples = toSpeechRate(joinBlocks([second.subarray(0, 1000), second.subarray(1000)]), 48000);
  assert.equal(samples.length, 16000);
  assert.ok(Math.abs(Math.max(...samples) - 0.5) < 0.01);
  assert.equal(toSpeechRate(second.subarray(0, 44100), 44100).length, 16000);

  const wav = encodeWav(samples, 16000);
  const view = new DataView(wav.buffer);
  assert.equal(Buffer.from(wav.subarray(0, 4)).toString(), "RIFF");
  assert.equal(Buffer.from(wav.subarray(8, 16)).toString(), "WAVEfmt ");
  assert.equal(view.getUint32(24, true), 16000);
  assert.equal(view.getUint32(40, true), 32000);
  assert.equal(wav.length, 32044);
  assert.deepEqual(new Uint8Array(Buffer.from(toBase64(wav), "base64")), wav);
});

test("samples out of range are clipped, not wrapped around", () => {
  const view = new DataView(encodeWav(Float32Array.of(2, -2), 16000).buffer);
  assert.equal(view.getInt16(44, true), 32767);
  assert.equal(view.getInt16(46, true), -32767);
});

test("a muted microphone is told apart from a quiet voice", () => {
  assert.equal(isSilent(new Float32Array(100)), true);
  assert.equal(isSilent(Float32Array.of(0, 0.01, 0)), false);
  assert.equal(isSilent(new Float32Array(0)), true);
});

test("dictated text lands at the caret, spaced from the words around it", () => {
  assert.deepEqual(insertDictation("", 0, 0, "Hola."), { value: "Hola.", caret: 5 });
  assert.deepEqual(insertDictation("Fix the", 7, 7, "tests"), { value: "Fix the tests", caret: 13 });
  assert.deepEqual(insertDictation("a c", 2, 2, "b"), { value: "a b c", caret: 3 });
  assert.deepEqual(insertDictation("open (), please", 6, 6, "it"), { value: "open (it), please", caret: 8 });
  assert.deepEqual(insertDictation("one two", 4, 7, "three"), { value: "one three", caret: 9 });
});

test("the speech model is never offered as a model to chat with", () => {
  assert.equal(isSpeechModel("C:\\models\\ggml-org\\Qwen3-ASR-0.6B-GGUF\\abc\\Qwen3-ASR-0.6B-Q8_0.gguf"), true);
  assert.equal(isSpeechModel("/models/Qwen3-ASR-0.6B-GGUF/other-model.gguf"), false);
  const file = (name) => ({ name, path: `/m/${name}`, size_mb: 1, is_projector: false });
  assert.equal(isAuxiliaryModel(file("Qwen3-ASR-0.6B-Q8_0.gguf")), true);
  assert.equal(isAuxiliaryModel(file("Qwen3-8B-Q4_K_M.gguf")), false);
});
