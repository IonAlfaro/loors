import assert from "node:assert/strict";
import { test } from "node:test";
import { HARNESS_TEMPLATES } from "../src/templates/harnesses.ts";
import { workflowMiniAppPreset } from "../src/app/miniapps/workflowMiniAppPreset.ts";

test("CV Studio is composed of an ordinary chat and PDF", () => {
  const { miniApp } = HARNESS_TEMPLATES.find(({ id }) => id === "cv-studio");
  assert.deepEqual(miniApp.design.widgets.map(({ kind }) => kind), ["chat", "pdf"]);
  assert.ok(miniApp.design.widgets.every(({ viewGroup }) => !viewGroup));
});

test("an explicit template reference selects an independent, localized draft", () => {
  const nodes = [{ id: "starter", data: { kind: "task_input", config: { miniAppTemplateId: "writing-workshop" } } }];
  const preset = workflowMiniAppPreset(nodes, "es");
  assert.equal(preset.name, "Taller de escritura");
  assert.equal(preset.design.inputs[0].label, "Turno del autor");
  assert.equal(preset.design.widgets[0].label, "Carpeta del libro");
  preset.design.widgets[0].label = "Custom";
  assert.equal(workflowMiniAppPreset(nodes, "es").design.widgets[0].label, "Carpeta del libro");
});

test("copying nodes from a workflow template does not select its interface", () => {
  const { nodes } = HARNESS_TEMPLATES.find(({ id }) => id === "cv-studio");
  assert.equal(workflowMiniAppPreset(nodes, "en"), undefined);
});
