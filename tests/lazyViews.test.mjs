import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

// Heavy views are code-split. A typo in a lazy import only fails at runtime,
// when the user opens that view, so check every target here.
test("every lazy import of the app shell resolves to a component that exports the expected name", () => {
  const source = readFileSync(new URL("../src/app/appShared.ts", import.meta.url), "utf8");
  const lazies = [...source.matchAll(/lazy\(\(\) => import\("\.\.\/([^"]+)"\)\.then\(\(module\) => \(\{ default: module\.(\w+) \}\)\)\)/g)];
  assert.ok(lazies.length >= 5, "expected the heavy views to be lazy-loaded");
  for (const [, path, name] of lazies) {
    const file = ["tsx", "ts"].map((ext) => new URL(`../src/${path}.${ext}`, import.meta.url)).find(existsSync);
    assert.ok(file, `${path} does not exist`);
    assert.match(readFileSync(file, "utf8"), new RegExp(`export (function|const) ${name}[\\s(<=]`), `${path} must export ${name}`);
  }
});
