import assert from "node:assert/strict";
import test from "node:test";
import { sharedContextPool } from "../src/components/agent/contextPool.ts";

const model = "C:/m/qwen.gguf";
const usage = {
  a: { model_path: model, used_tokens: 40000 },
  b: { model_path: model, used_tokens: 30000 },
  c: { model_path: "C:/m/other.gguf", used_tokens: 9000 },
};

test("chats generating at once on one local model are summed against the shared window", () => {
  assert.deepEqual(sharedContextPool(usage, ["a", "b"], model, true), { chats: 2, usedTokens: 70000 });
});

test("idle chats and chats on another model do not count", () => {
  assert.deepEqual(sharedContextPool(usage, ["a"], model, true), { chats: 1, usedTokens: 40000 });
  assert.deepEqual(sharedContextPool(usage, ["a", "c"], model, true), { chats: 1, usedTokens: 40000 });
});

test("cloud and API models have no shared local window", () => {
  assert.deepEqual(sharedContextPool(usage, ["a", "b"], model, false), { chats: 0, usedTokens: 0 });
});
