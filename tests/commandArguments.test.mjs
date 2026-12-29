import assert from "node:assert/strict";
import test from "node:test";
import { splitArguments } from "../src/lib/commandArguments.ts";

// The same cases as `split_arguments_tests` in `node_config.rs`.
test("quotes keep spaces together and JSON stays as written", () => {
  const cases = [
    ["", []],
    ["  -y  pkg ", ["-y", "pkg"]],
    [String.raw`"C:\My files" x`, [String.raw`C:\My files`, "x"]],
    [String.raw`--root="C:\My files" x`, [String.raw`--root=C:\My files`, "x"]],
    ['--json {"a":1}', ["--json", '{"a":1}']],
    ['"open end', ['"open', "end"]],
  ];
  for (const [line, expected] of cases) assert.deepEqual(splitArguments(line), expected, line);
});
