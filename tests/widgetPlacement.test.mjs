import assert from "node:assert/strict";
import test from "node:test";
import { placeWidget, widgetPairSide, dropSide } from "../src/app/miniapps/widgetPlacement.ts";

const widget = (id, wide = false) => ({ id, wide, kind: "text", label: id });
test("side drops create a persistent left and right pair", () => {
  const result = placeWidget([widget("a", true), widget("b", true), widget("c")], "c", "a", "left");
  assert.deepEqual(result.map(w => w.id), ["c", "a", "b"]);
  assert.equal(result[0].wide, false);
  assert.equal(result[1].wide, false);
  assert.equal(widgetPairSide(result, 0), "left");
  assert.equal(widgetPairSide(result, 1), "right");
});
test("moving a row item leaves the other pair intact", () => {
  const pair = [{ ...widget("a"), pair: "a" }, { ...widget("b"), pair: "a" }, widget("c")];
  const result = placeWidget(pair, "c", "a", "after");
  assert.deepEqual(result.map(w => w.id), ["a", "b", "c"]);
  assert.equal(widgetPairSide(result, 0), "left");
});
test("drop zones distinguish sides and vertical positions", () => {
  const rect = { left: 0, top: 0, width: 100, height: 100 };
  assert.equal(dropSide(rect, 90, 50), "right");
  assert.equal(dropSide(rect, 10, 50), "left");
  assert.equal(dropSide(rect, 50, 10), "before");
  assert.equal(dropSide(rect, 50, 90), "after");
});
