import assert from "node:assert/strict";
import test from "node:test";
import { cacheGibAt, contextPicks, memoryFit, rescaleForCacheTypes } from "../src/components/modelTuning/kvMemory.ts";

test("a lighter cache type shrinks the estimate by the ratio of element sizes", () => {
  const f16 = { k: "f16", v: "f16" };
  const q8 = { k: "q8_0", v: "q8_0" };
  const q4 = { k: "q4_0", v: "q4_0" };
  assert.equal(rescaleForCacheTypes(1000, f16, f16), 1000);
  assert.ok(Math.abs(rescaleForCacheTypes(1000, f16, q8) - 531.25) < 0.01);
  assert.ok(Math.abs(rescaleForCacheTypes(1000, f16, q4) - 281.25) < 0.01);
  // From a quantized estimate back to f16 is the inverse.
  assert.ok(Math.abs(rescaleForCacheTypes(531.25, q8, f16) - 1000) < 0.01);
  // Mixed K/V and unknown types fall back to f16 sizes.
  assert.ok(rescaleForCacheTypes(1000, f16, { k: "q8_0", v: "f16" }) < 1000);
  assert.equal(rescaleForCacheTypes(1000, f16, { k: "weird", v: "weird" }), 1000);
});

test("the cache grows with the context and keeps its fixed part", () => {
  const gib = 1073741824;
  assert.equal(cacheGibAt(gib / 1000, 0, 4000), 4);
  assert.equal(cacheGibAt(0, gib, 123456), 1);
});

test("memory fit warns before the budget is full", () => {
  assert.equal(memoryFit(5, 16), "ok");
  assert.equal(memoryFit(12, 16), "tight");
  assert.equal(memoryFit(15, 16), "over");
  assert.equal(memoryFit(5, 0), "ok");
});

test("quick picks stop at the model's limit", () => {
  assert.deepEqual(contextPicks(40960), [8192, 16384, 32768]);
  assert.deepEqual(contextPicks(null).at(-1), 262144);
  assert.deepEqual(contextPicks(4096), [4096]);
});
