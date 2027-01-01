import assert from "node:assert/strict";
import test from "node:test";
import { nextCanvasBounds, withCanvasBounds } from "../src/app/miniapps/canvasBounds.ts";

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
