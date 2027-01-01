import assert from "node:assert/strict";
import test from "node:test";
import { canvasWithinLimits, MAX_CANVAS_EXTENT, nextCanvasBounds, withCanvasBounds } from "../src/app/miniapps/canvasBounds.ts";

test("new components are placed below the existing canvas content", () => {
  const chat = nextCanvasBounds("chat", []);
  const list = nextCanvasBounds("list", [{ kind: "chat", bounds: chat }]);
  assert.equal(chat.unit, "px");
  assert.ok(list.y >= chat.y + chat.height);
  assert.equal(list.unit, "px");
});

test("legacy components receive bounds without changing existing positions", () => {
  const existing = { kind: "map", bounds: { x: 80, y: 500, width: 400, height: 250, unit: "px" } };
  const positioned = withCanvasBounds([{ kind: "chat" }, existing, { kind: "list" }]);
  assert.equal(positioned[1], existing);
  assert.ok(positioned[2].bounds.y >= 750);
});

test("the limit measures the content span rather than its coordinates", () => {
  const first = { bounds: { x: -40000, y: 32000, width: 420, height: 560, unit: "px" } };
  const last = { bounds: { ...first.bounds, x: first.bounds.x + MAX_CANVAS_EXTENT - 560, width: 560 } };
  assert.equal(canvasWithinLimits([first, last]), true);
  assert.equal(canvasWithinLimits([first, { bounds: { ...last.bounds, x: last.bounds.x + 1 } }]), false);
  assert.equal(canvasWithinLimits([{ bounds: { ...first.bounds, height: MAX_CANVAS_EXTENT + 1 } }]), false);
});

test("legacy percentage bounds and fallback rows still count toward the vertical limit", () => {
  assert.equal(canvasWithinLimits([
    { bounds: { x: 0, y: -20000, width: 100, height: MAX_CANVAS_EXTENT - 200 } },
    { kind: "text" },
  ]), false);
});
