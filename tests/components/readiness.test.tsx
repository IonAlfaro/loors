import { expect, it } from "vitest";
import { getHarnessReadiness } from "../../src/lib/harnessReadiness";
import { HARNESS_TEMPLATES } from "../../src/templates/harnesses";
import type { LoorsFlowNode } from "../../src/types/graph";

const configured = (id: string, extra: Record<string, Record<string, unknown>> = {}) => {
  const { nodes, edges } = HARNESS_TEMPLATES.find((template) => template.id === id)!;
  const set: Record<string, Record<string, unknown>> = { model: { modelPath: "C:/m.gguf" }, ...extra };
  return getHarnessReadiness(
    nodes.map((n) => ({ ...n, data: { ...n.data, config: { ...n.data.config, ...set[n.id] } } })) as LoorsFlowNode[],
    edges,
  );
};

it("asks a workflow with a trigger for its bot and its folder, never for a task", () => {
  const folder = { folder: { workspace: "C:/prices" } };
  expect(configured("price-tracker", folder).ready).toBe(false);
  const ready = configured("price-tracker", { ...folder, input: { botToken: "1:a", allowedChatId: "7" } });
  expect(ready.issues).toEqual([]);
  expect(ready.ready).toBe(true);
});

it("still asks for the task when a person starts the workflow", () => {
  expect(configured("novelist", { input: { workspace: "C:/novel" } }).hasTask).toBe(false);
});
