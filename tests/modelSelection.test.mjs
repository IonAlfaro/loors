import assert from "node:assert/strict";
import test from "node:test";
import { LEGACY_EXAMPLE_MODEL_PATH, selectedModelPath } from "../src/lib/modelSelection.ts";
import { NODE_BLUEPRINTS } from "../src/types/graph.ts";

test("new model nodes do not name an uninstalled example model", () => {
  assert.equal(NODE_BLUEPRINTS.local_model.defaultConfig.modelPath, "");
});

test("legacy example paths are treated as unconfigured", () => {
  assert.equal(selectedModelPath(LEGACY_EXAMPLE_MODEL_PATH), "");
  assert.equal(selectedModelPath(null), "");
  assert.equal(selectedModelPath(" cloud::provider::model "), "cloud::provider::model");
});

test("new nodes do not execute example commands or contact example services", () => {
  const defaults = (kind) => NODE_BLUEPRINTS[kind].defaultConfig;
  assert.equal(defaults("task_input").prompt, "");
  assert.equal(defaults("shell").command, "");
  assert.equal(defaults("custom").commandTemplate, "");
  assert.equal(defaults("http_request").url, "");
  assert.equal(defaults("http_request").headersJson, "{}");
  assert.equal(defaults("mcp_server").command, "");
  assert.equal(defaults("mcp_server").args, "");
  assert.equal(defaults("database").query, "");
});
