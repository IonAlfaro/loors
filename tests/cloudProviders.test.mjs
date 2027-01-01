import assert from "node:assert/strict";
import { test } from "node:test";
import { hasAvailableCloudModels } from "../src/lib/cloudProviders.ts";

test("only enabled providers with models are available", () => {
  assert.equal(hasAvailableCloudModels({ enabled: true, models: ["model"] }), true);
  assert.equal(hasAvailableCloudModels({ enabled: false, models: ["model"] }), false);
  assert.equal(hasAvailableCloudModels({ enabled: true, models: [] }), false);
  assert.equal(hasAvailableCloudModels({ enabled: false, models: [] }), false);
});
