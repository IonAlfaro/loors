import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import { es } from "../src/translations/es.ts";
import { tr } from "../src/translations/translate.ts";

const gaps = (text) => [...new Set([...text.matchAll(/(?<!\{)\{(\w+)\}/g)].map((gap) => gap[1]).filter((name) => !/^[A-Z_]+$/.test(name)))].sort();

const code = readdirSync("src", { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile() && /\.tsx?$/.test(entry.name) && !/translations/.test(entry.parentPath))
  .map((entry) => readFileSync(`${entry.parentPath}/${entry.name}`, "utf8"))
  .join("\n");

test("a translation only uses the values its English text has", () => {
  for (const [english, spanish] of Object.entries(es)) {
    const known = gaps(english);
    assert.deepEqual(gaps(spanish).filter((name) => !known.includes(name)), [], english);
  }
});

test("every translated text is still in the code", () => {
  const unused = Object.keys(es).filter((text) => !code.includes(JSON.stringify(text)));
  assert.deepEqual(unused, []);
});

test("no text is in two places", () => {
  const seen = readdirSync("src/translations/es").flatMap((file) =>
    [...readFileSync(`src/translations/es/${file}`, "utf8").matchAll(/^ {2}("(?:[^"\\]|\\.)*"):/gm)].map((key) => key[1]));
  assert.equal(seen.length, new Set(seen).size);
});

test("texts take their values, keep template variables and hide their mark", () => {
  assert.equal(tr("en", "{count} models", { count: 3 }), "3 models");
  assert.equal(tr("es", "{count} models", { count: 3 }), "3 modelos");
  assert.equal(tr("en", "All##feminine"), "All");
  assert.equal(tr("es", "All##feminine"), "Todas");
  assert.match(tr("es", "Use {{payload}} to place incoming webhook, Telegram, or email content", { payload: "x" }), /\{\{payload\}\}/);
});
