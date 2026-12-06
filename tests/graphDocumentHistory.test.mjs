import assert from "node:assert/strict";
import test from "node:test";
import { GraphDocumentHistory } from "../src/store/graphDocumentHistory.ts";

const snapshot = (name) => ({
  nodes: [{ id: name, data: { config: { name } } }],
  edges: [],
});

test("document histories keep undo and redo isolated by tab", () => {
  const history = new GraphDocumentHistory();
  const empty = snapshot("empty");
  const first = snapshot("first");
  const second = snapshot("second");
  history.record("tab-a", first, empty);
  history.record("tab-b", second, empty);

  assert.equal(history.restore("tab-a", "undo", first), empty);
  assert.equal(history.restore("tab-a", "redo", empty), first);
  assert.equal(history.restore("tab-b", "undo", second), empty);
});

test("drag gestures form one edit and block undo until the gesture ends", () => {
  const history = new GraphDocumentHistory();
  const start = snapshot("start");
  const moved = snapshot("moved");
  history.beginDrag("tab-a", start);
  history.beginDrag("tab-a", snapshot("ignored-second-start"));
  assert.equal(history.isDragging("tab-a"), true);
  assert.equal(history.restore("tab-a", "undo", moved), undefined);
  assert.equal(history.takeDragStart("tab-a"), start);
  history.record("tab-a", moved, start);
  assert.equal(history.restore("tab-a", "undo", moved), start);
});

test("history is bounded and deleting a tab releases its history", () => {
  const history = new GraphDocumentHistory();
  for (let index = 0; index < 101; index += 1) {
    history.record("tab-a", snapshot(`state-${index}`));
  }
  for (let index = 100; index > 0; index -= 1) {
    assert.equal(history.restore("tab-a", "undo", snapshot("current"))?.nodes[0].id, `state-${index}`);
  }
  assert.equal(history.restore("tab-a", "undo", snapshot("current")), undefined);
  history.delete("tab-a");
  assert.equal(history.restore("tab-a", "undo", snapshot("current")), undefined);
});
