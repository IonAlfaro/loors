/** Portable workflow app documents. Import always creates an independent library entry. */

import { invoke, isTauriDesktop } from "../../lib/bridge";
import { parseWorkflowJson, type LoorsWorkflowFile } from "../../types/graph";
import { newInterfaceId } from "./interfaceCatalog";
import { outputBinding, parseMiniApp, validDesign, type MiniApp } from "./model";

export interface WorkflowAppPackage {
  format: "loorsapp";
  version: 1;
  workflow: LoorsWorkflowFile;
  application?: MiniApp;
}

export function packageWorkflowApp(workflow: LoorsWorkflowFile, application?: MiniApp | null): WorkflowAppPackage {
  return {
    format: "loorsapp", version: 1,
    workflow: {
      ...workflow,
      nodes: workflow.nodes.map(({ selected: _selected, dragging: _dragging, measured: _measured, ...node }) => node),
      edges: workflow.edges.map(({ selected: _selected, ...edge }) => edge),
    },
    ...(application ? { application: { ...application, workflowName: workflow.name, workflowPath: "", hidden: false } } : {}),
  };
}

export function parseWorkflowAppPackage(raw: string): WorkflowAppPackage {
  if (raw.length > 8 * 1024 * 1024) throw new Error("Application package is too large.");
  const data = JSON.parse(raw) as Partial<WorkflowAppPackage> | null;
  if (!data || data.format !== "loorsapp" || data.version !== 1) throw new Error("Unsupported application package.");
  const workflow = parseWorkflowJson(JSON.stringify(data.workflow));
  if (data.application === undefined) return { format: "loorsapp", version: 1, workflow };
  const application = parseMiniApp(data.application);
  if (!application || !validDesign(application.design, workflow.nodes)) throw new Error("Invalid application connections.");
  return { format: "loorsapp", version: 1, workflow, application };
}

/** Rebind output ports to the new app ID so imported runs feed the new interface. */
export function rebindWorkflowApp(bundle: WorkflowAppPackage, id: string, name: string): LoorsWorkflowFile {
  if (!bundle.application) return { ...bundle.workflow, name };
  const outputs = new Map(bundle.application.design.outputs.map((output) => [output.nodeId, output]));
  return {
    ...bundle.workflow, name,
    nodes: bundle.workflow.nodes.map((node) => {
      if (node.data.kind !== "output") return node;
      const output = outputs.get(node.id);
      return { ...node, data: { ...node.data, config: {
        ...node.data.config, miniAppOutput: output ? outputBinding(id, output) : null,
      } } };
    }),
  };
}

export async function importWorkflowApp(raw: string) {
  const bundle = parseWorkflowAppPackage(raw);
  const id = newInterfaceId();
  const entries = await invoke<{ name: string }[]>("list_saved_workflows");
  const taken = new Set(entries.map(({ name }) => name.toLowerCase()));
  const base = bundle.workflow.name.trim().replace(/[^\p{L}\p{N}_-]/gu, "-").replace(/^-+|-+$/g, "") || "workflow";
  let name = base;
  for (let suffix = 2; taken.has(name.toLowerCase()); suffix++) {
    name = `${base}-${suffix}`;
  }
  const workflow = rebindWorkflowApp(bundle, id, name);
  const path = await invoke<string>("save_workflow_to_library", {
    name, content: JSON.stringify(workflow, null, 2), createOnly: true,
  });
  const application: MiniApp | null = bundle.application
    ? { ...bundle.application, id, workflowName: name, workflowPath: path, hidden: true } : null;
  try {
    if (application) await invoke("save_miniapp", { app: application });
  } catch (error) {
    try { await invoke("delete_workflow_from_library", { path }); } catch { /* Preserve the original error. */ }
    throw error;
  }
  window.dispatchEvent(new Event("workflow-apps-changed"));
  return { workflow, application };
}

export async function exportWorkflowApp(workflow: LoorsWorkflowFile, app: MiniApp | null | undefined, spanish: boolean) {
  const content = JSON.stringify(packageWorkflowApp(workflow, app), null, 2);
  const name = app?.name.trim() || workflow.name || "application";
  if (isTauriDesktop()) {
    const result = await invoke<{ status: "saved" | "cancelled" | "picker_unavailable" }>("export_workflow_app_file", {
      name, content, spanish,
    });
    if (result.status !== "picker_unavailable") return result.status === "saved";
  }
  const url = URL.createObjectURL(new Blob([content], { type: "application/json" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = `${name.replace(/[^\p{L}\p{N}_-]/gu, "-")}.loorsapp`;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  return true;
}
