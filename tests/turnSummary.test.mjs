import assert from "node:assert/strict";
import test from "node:test";
import { isTestCommand, summarizeTurn } from "../src/lib/turnSummary.ts";

test("only a command whose exit code is that of its tests counts as a test run", () => {
  for (const yes of ["npm test", "cd app && npx vitest run", "cargo test --lib", "python -m pytest -q", "make test"]) assert.equal(isTestCommand(yes), true, yes);
  for (const no of ["npm test | tail -5", "npm test || true", "npm test; echo done", "npm test && git push", "cat test.txt", "npm run build"]) assert.equal(isTestCommand(no), false, no);
});

const edit = (id, over = {}) => ({ id, name: "edit_file", argsJson: "{}", status: "success", filePath: "a.ts", addedLines: 2, removedLines: 1, undone: false, ...over });
const run = (exitCode) => ({ id: "t", name: "run_cmd", argsJson: '{"command":"npm test"}', status: "success", exitCode, addedLines: 0, removedLines: 0 });
const turn = (...toolCalls) => [{ id: "old", role: "assistant", toolCalls: [edit("z", { filePath: "z.ts" })] }, { id: "u", role: "user", toolCalls: [] }, { id: "m", role: "assistant", toolCalls }];

test("the summary covers the last turn only, without edits that were undone or failed", () => {
  const s = summarizeTurn(turn(edit("1"), edit("2"), edit("3", { undone: true, filePath: "b.ts" }), edit("4", { status: "error", filePath: "c.ts" }), run(0)));
  assert.deepEqual([s.files, s.added, s.removed, s.tests], [["a.ts"], 4, 2, "passed"]);
  assert.deepEqual(s.undoable.map((e) => e.callId), ["2", "1"]);
});

test("tests that ran before the last edit say nothing about it", () => {
  assert.equal(summarizeTurn(turn(run(0), edit("1"))).tests, null);
  assert.equal(summarizeTurn(turn(edit("1"), run(1))).tests, "failed");
});

test("what Loors checked goes with the last message, and undoing an edit makes it old", () => {
  const check = { status: "passed", commands: ["npm test"], detail: "", changedTests: ["a.test.ts"] };
  const messages = turn(edit("1"));
  messages.at(-1).check = check;
  assert.deepEqual(summarizeTurn(messages).check, check);
  messages.at(-1).toolCalls.push(edit("2", { undone: true }));
  assert.equal(summarizeTurn(messages).check, null);
  assert.equal(summarizeTurn(turn(edit("1"))).check, null);
});
