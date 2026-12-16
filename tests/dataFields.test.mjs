import assert from "node:assert/strict";
import test from "node:test";
import { fieldsOf, upstreamOf } from "../src/lib/dataFields.ts";

test("the fields of a step's output are named as the engine reads them", () => {
  const paths = fieldsOf('```json\n{"total": 1200, "lines": [{"sku": "A"}, {"sku": "B"}], "a.b": 1, "note": null}\n```');
  assert.deepEqual(paths.map((f) => f.path), ["total", "lines", "lines.0", "lines.0.sku", "note"]);
  assert.equal(paths[0].sample, "1200");
  assert.deepEqual(fieldsOf("plain text"), []);
});

test("upstream steps survive loops and exclude the step itself", () => {
  const edges = [{ source: "a", target: "b" }, { source: "b", target: "c" }, { source: "c", target: "b" }, { source: "c", target: "d" }];
  assert.deepEqual([...upstreamOf("c", edges)].sort(), ["a", "b"]);
});
