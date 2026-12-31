import assert from "node:assert/strict";
import test from "node:test";
import { NODE_BLUEPRINTS } from "../src/types/graph/blueprints.ts";
import { startingConfig } from "../src/types/graph/startingConfig.ts";

const variables = (value) => [...new Set(JSON.stringify(value).match(/\{\{\w+\}\}/g) ?? [])].sort();

test("a step starts with the same settings in both languages, only its texts change", () => {
  let translated = 0;
  for (const kind of Object.keys(NODE_BLUEPRINTS)) {
    const english = startingConfig(kind, "en");
    const spanish = startingConfig(kind, "es");
    assert.deepEqual(english, NODE_BLUEPRINTS[kind].defaultConfig);
    assert.deepEqual(Object.keys(spanish), Object.keys(english), kind);
    for (const key of Object.keys(english)) {
      if (spanish[key] === english[key]) continue;
      translated += 1;
      assert.equal(typeof spanish[key], typeof english[key], `${kind}.${key}`);
      assert.deepEqual(variables(spanish[key]), variables(english[key]), `${kind}.${key}`);
    }
  }
  assert.ok(translated > 0);
});

test("the blueprints hold no Spanish", () => {
  assert.doesNotMatch(JSON.stringify(NODE_BLUEPRINTS), /[áéíóúñ¿¡]/i);
});
