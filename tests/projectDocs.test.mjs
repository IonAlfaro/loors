// The documentation is part of the code: modules say what they are for, and what the
// documents point to exists.
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function filesIn(folder, wanted) {
  return readdirSync(join(root, folder), { recursive: true })
    .map((name) => `${folder}/${String(name).replaceAll("\\", "/")}`)
    .filter(wanted);
}

const rust = filesIn("src-tauri/src", (name) => name.endsWith(".rs"));
const documents = [
  "README.md",
  ...filesIn("docs", (name) => name.endsWith(".md")),
  ...filesIn(".github", (name) => name.endsWith(".md")),
];

test("every Rust module opens by saying what it is for", () => {
  const silent = rust
    // `tests.rs` holds the tests of the module it is named after.
    .filter((name) => !name.endsWith("/tests.rs"))
    .filter((name) => !readFileSync(join(root, name), "utf8").startsWith("//! "));
  assert.deepEqual(silent, []);
});

test("every file of the interface says what it is for", () => {
  const silent = filesIn("src", (name) => /\.tsx?$/.test(name)).filter((name) => {
    const text = readFileSync(join(root, name), "utf8").replaceAll("\r\n", "\n");
    // At the top of the file, or on what it exports.
    return !/^\/[/*]/.test(text) && !/\*\/\nexport /.test(text);
  });
  assert.deepEqual(silent, []);
});

test("links between documents lead somewhere", () => {
  const broken = [];
  for (const document of documents) {
    const text = readFileSync(join(root, document), "utf8").replace(/```[\s\S]*?```/g, "");
    for (const [, target] of text.matchAll(/\]\(([^)\s]+)\)/g)) {
      if (/^([a-z]+:|#)/.test(target)) continue;
      const path = join(root, dirname(document), decodeURI(target.split("#")[0]));
      if (!existsSync(path)) broken.push(`${document}: ${target}`);
    }
  }
  assert.deepEqual(broken, []);
});

test("the source files named in the contributor documents exist", () => {
  const sources = [
    ...rust,
    ...filesIn("src", () => true),
    ...filesIn("tests", () => true),
    ...filesIn("src-tauri/tests", () => true),
  ];
  const missing = [];
  for (const document of ["docs/architecture.md", ".github/CONTRIBUTING.md"]) {
    const text = readFileSync(join(root, document), "utf8");
    for (const [, name] of text.matchAll(/`([\w./-]+\.(?:rs|tsx?|mjs|css))(?:::\w+)?`/g)) {
      if (!sources.some((source) => source === name || source.endsWith(`/${name}`))) {
        missing.push(`${document}: ${name}`);
      }
    }
  }
  assert.deepEqual(missing, []);
});
