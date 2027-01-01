import { beforeEach, describe, expect, it, vi } from "vitest";
import { cvStudio } from "../../src/templates/cvStudio";
import { cvStudioInterface } from "../../src/templates/miniAppPresets";
import { importWorkflowApp, packageWorkflowApp, parseWorkflowAppPackage, rebindWorkflowApp } from "../../src/app/miniapps/workflowAppTransfer";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("../../src/lib/bridge", () => ({ invoke: mocks.invoke, isTauriDesktop: () => false }));

const workflow = { schemaVersion: 1 as const, name: "CV Studio", nodes: cvStudio.nodes, edges: cvStudio.edges };
const app = { id: "old-id", name: "CV Studio", workflowName: "CV Studio", workflowPath: "/old", design: cvStudioInterface.design };
const raw = JSON.stringify(packageWorkflowApp(workflow, app));

describe("workflow application packages", () => {
  beforeEach(() => { mocks.invoke.mockReset(); });

  it("validates a round trip and rebinds output to the new ID", () => {
    const parsed = parseWorkflowAppPackage(raw);
    expect(parsed.application.workflowPath).toBe("");
    const rebound = rebindWorkflowApp(parsed, "new-id", "CV-Studio-2");
    expect(rebound.nodes.find((node) => node.id === "cvOutput")?.data.config.miniAppOutput)
      .toMatchObject({ appId: "new-id", port: "cv-output" });
    expect(() => parseWorkflowAppPackage('{"format":"loorsapp","version":2}')).toThrow();
  });

  it("creates a separate library entry and cleans it up if app storage fails", async () => {
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "list_saved_workflows") return [{ name: "CV-Studio" }];
      if (command === "save_workflow_to_library") return "/library/CV-Studio-2.loors.json";
      if (command === "save_miniapp") throw new Error("storage failed");
      return null;
    });
    await expect(importWorkflowApp(raw)).rejects.toThrow("storage failed");
    expect(mocks.invoke).toHaveBeenCalledWith("save_workflow_to_library", expect.objectContaining({ name: "CV-Studio-2", createOnly: true }));
    expect(mocks.invoke).toHaveBeenCalledWith("delete_workflow_from_library", { path: "/library/CV-Studio-2.loors.json" });
  });

  it("supports workflows without an interface in the same package format", async () => {
    const workflowOnly = JSON.stringify(packageWorkflowApp(workflow));
    const parsed = parseWorkflowAppPackage(workflowOnly);
    expect(parsed.application).toBeUndefined();
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "list_saved_workflows") return [];
      if (command === "save_workflow_to_library") return "/library/CV-Studio.loors.json";
      return null;
    });
    const imported = await importWorkflowApp(workflowOnly);
    expect(imported.application).toBeNull();
    expect(mocks.invoke).not.toHaveBeenCalledWith("save_miniapp", expect.anything());
  });

  it("imports an application as a hidden draft until it is explicitly published", async () => {
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "list_saved_workflows") return [];
      if (command === "save_workflow_to_library") return "/library/CV-Studio.loors.json";
      return null;
    });
    const { application } = await importWorkflowApp(raw);
    expect(application?.hidden).toBe(true);
    expect(application?.id).not.toBe(app.id);
    expect(mocks.invoke).toHaveBeenCalledWith("save_miniapp", { app: expect.objectContaining({ hidden: true }) });
  });
});
