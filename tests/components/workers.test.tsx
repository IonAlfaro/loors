import { fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { FormatEditsSetting } from "../../src/components/FormatEditsSetting";
import { PermissionCard } from "../../src/components/agent/PermissionCard";
import { WorkerList } from "../../src/components/agent/composer/ComposerWorkers";
import type { AgentWorker } from "../../src/types/graph";

const worker = (id: string, more: Partial<AgentWorker>): AgentWorker =>
  ({ id, name: `Task ${id}`, state: "working", tool: "", note: "", files: null, check: null, ...more });

test("each worker says what it is doing and what is still to be taken from it", () => {
  const workers = [
    worker("w1", { tool: "edit_file", note: "a.ts" }),
    worker("w2", { state: "finished", files: 2, check: "failed" }),
    worker("w3", { state: "taken", files: 0 }),
    worker("w4", { state: "failed", note: "No model" }),
  ];
  const { rerender } = render(<WorkerList workers={workers} locale="en" />);
  expect(screen.getAllByRole("listitem").map((item) => item.textContent)).toEqual([
    "Task w1Editing a.ts",
    "Task w22 files that are not in the project yet · check failed",
    "Task w3Its changes are in the project",
    "Task w4No model",
  ]);
  rerender(<WorkerList workers={workers} locale="es" />);
  expect(screen.getByText("2 archivos que aún no están en el proyecto · comprobación fallida")).toBeTruthy();
});

test("a permission shows who asks and the changes that would be taken", () => {
  const request = { requestId: "r", callId: "c", toolName: "run_cmd", summary: "", preview: '{"command":"npm test"}', allowances: [], always: [] };
  const { rerender, container } = render(<PermissionCard request={{ ...request, askedBy: "Parser" }} locale="en" onDecide={vi.fn()} />);
  expect(screen.getByText("Asked by the worker Parser, in its own copy of the project.")).toBeTruthy();
  const changes = JSON.stringify({ worker: "w1", files: ["a.ts (+1 -0)"], diff: "+one" });
  rerender(<PermissionCard request={{ ...request, toolName: "take_worker_changes", preview: changes }} locale="en" onDecide={vi.fn()} />);
  expect(container.textContent).toContain("a.ts (+1 -0)");
  expect(container.textContent).toContain("+one");
  expect(container.textContent).not.toContain("w1");
  const hooks = JSON.stringify({ file: ".loors/hooks.json", hooks: [{ on: "after_tool", run: "npm run lint" }] });
  rerender(<PermissionCard request={{ ...request, toolName: "project_hooks", preview: hooks }} locale="es" onDecide={vi.fn()} />);
  expect(screen.getByRole("group").getAttribute("aria-label"))
    .toBe("Este proyecto quiere ejecutar sus propios comandos mientras el agente trabaja");
  expect(container.textContent).toContain("npm run lint");
});

test("formatting is on unless it is turned off", () => {
  const onSave = vi.fn();
  const { rerender } = render(<FormatEditsSetting disabled={false} onSave={onSave} />);
  fireEvent.click(screen.getByRole("switch"));
  expect(onSave).toHaveBeenLastCalledWith(false);
  rerender(<FormatEditsSetting value={false} disabled={false} onSave={onSave} />);
  fireEvent.click(screen.getByRole("switch"));
  expect(onSave).toHaveBeenLastCalledWith(undefined);
});
