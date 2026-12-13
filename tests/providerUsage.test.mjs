import assert from "node:assert/strict";
import test from "node:test";
import { cloudProviderOf, usageToday } from "../src/components/agent/composer/providerUsageMath.ts";

test("only cloud model paths name a provider", () => {
  assert.equal(cloudProviderOf("cloud::chatgpt::gpt-6-luna"), "chatgpt");
  assert.equal(cloudProviderOf("/models/qwen.gguf"), null);
  assert.equal(cloudProviderOf("cloud::"), null);
});

test("today adds up only the hours of the local day", () => {
  const now = new Date(2026, 11, 13, 15, 30);
  const midnight = new Date(2026, 11, 13).getTime() / 1000;
  const usage = {
    providerId: "chatgpt",
    hours: [
      { hour: midnight - 7200, requests: 9, inputTokens: 900, outputTokens: 90 },
      { hour: midnight, requests: 2, inputTokens: 100, outputTokens: 10 },
      { hour: midnight + 3600 * 14, requests: 1, inputTokens: 50, outputTokens: 5 },
    ],
  };
  assert.deepEqual(usageToday(usage, now), { requests: 3, inputTokens: 150, outputTokens: 15 });
  assert.deepEqual(usageToday(undefined, now), { requests: 0, inputTokens: 0, outputTokens: 0 });
});

test("rate limit resets read as a countdown from when the headers came", async () => {
  const { resetInSeconds, formatResetIn } = await import("../src/components/agent/composer/providerUsageMath.ts");
  const read = 1_000_000;
  assert.equal(resetInSeconds("6m0s", read, read), 360);
  assert.equal(resetInSeconds("1m12s", read, read + 12_000), 60);
  assert.equal(resetInSeconds("20ms", read, read), 0.02);
  assert.equal(resetInSeconds("30", read, read + 10_000), 20);
  assert.equal(resetInSeconds("2026-12-13T10:00:30Z", 0, Date.parse("2026-12-13T10:00:00Z")), 30);
  assert.equal(resetInSeconds("soon", read, read), null);
  assert.equal(formatResetIn(360, false), "Refills in 6 min");
  assert.equal(formatResetIn(72, true), "Se recarga en 1 min 12 s");
  assert.equal(formatResetIn(40, false), "Refills in 40 s");
  assert.equal(formatResetIn(0.5, false), null);
});
