import { expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { WorkflowOverview } from "../../src/components/inspector/WorkflowOverview";
import { HARNESS_TEMPLATES } from "../../src/templates/harnesses";
import { translator } from "../../src/translations/translate";
import type { InspectorState } from "../../src/components/inspector/useInspectorState";

it("presents workflow setup as fields without a numbered checklist", () => {
  const template = HARNESS_TEMPLATES.find((item) => item.id === "novelist")!;
  const nodes = template.nodes;
  const state = {
    locale: "en", L: translator("en"), workflowName: "first-workflow",
    runStatus: "idle", nodes, edges: template.edges,
    taskNode: nodes.find((node) => node.data.kind === "task_input"),
    modelNode: nodes.find((node) => node.data.kind === "local_model"),
    updateNodeConfig: vi.fn(), jumpToNode: vi.fn(),
    renderModelSelect: () => <select aria-label="Model"><option>Choose</option></select>,
  } as unknown as InspectorState;
  render(<WorkflowOverview state={state} onStartHarness={vi.fn()} onShowConsole={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "first-workflow" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Task" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Project folder" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Model" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Choose folder" })).toBeTruthy();
  expect(screen.queryByText("Setup needed")).toBeNull();
});
