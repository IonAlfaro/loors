/** The name of a workflow and the templates it can start from. */
import { LEGACY_EXAMPLE_MODEL_PATH } from "../lib/modelSelection.ts";

import type { StateCreator } from "zustand";
import { HARNESS_TEMPLATES } from "../templates/harnesses.ts";
import { modelTitle } from "./graphCanvasSlice.ts";
import { freeName } from "../lib/freeName.ts";
import { snapshotActiveTab } from "./harnessRunState.ts";
import { takenWorkflowNames } from "./harnessTabsSlice.ts";
import type { GraphStoreState } from "./useGraphStore";

type WorkflowLifecycleActions = Pick<GraphStoreState, "loadTemplate" | "setWorkflowName">;

export const createWorkflowLifecycleSlice: StateCreator<GraphStoreState, [], [], WorkflowLifecycleActions> = (set, get) => ({
  setWorkflowName: (workflowName) => {
    const s = get();
    set({
      workflowName,
      dirty: true,
      harnessTabs: s.harnessTabs.map((t) =>
        t.id === s.activeHarnessTabId ? { ...t, workflowName, dirty: true } : t
      ),
    });
  },
  loadTemplate: (templateId) => {
    const tpl = HARNESS_TEMPLATES.find((t) => t.id === templateId);
    if (!tpl) return;
    const prevNodes = get().nodes;
    const storeActiveModel = get().activeModelPath.trim();
    const prevNodeModel = String(
      prevNodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
    ).trim();
    const effectivePrevModel =
      storeActiveModel ||
      (prevNodeModel && prevNodeModel !== LEGACY_EXAMPLE_MODEL_PATH
        ? prevNodeModel
        : "");
    const shortModelTitle = modelTitle(effectivePrevModel);
    const prevWorkspace = String(
      prevNodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? ""
    );
    const hasRealPrevWorkspace =
      prevWorkspace.trim().length > 0 && prevWorkspace.trim() !== ".";

    const starter = tpl.miniApp && tpl.nodes.find(({ data }) => data.kind === "task_input" || data.kind === "trigger");
    get().createHarnessTab();
    set({
      workflowName: freeName(tpl.id, takenWorkflowNames(get(), get().activeHarnessTabId)),
      dirty: true,
      nodes: structuredClone(tpl.nodes).map((n) => {
        const nextConfig = { ...n.data.config };
        if (starter && n.id === starter.id) nextConfig.miniAppTemplateId = tpl.id;
        let nextTitle = n.data.title;
        if (n.data.kind === "local_model" && effectivePrevModel) {
          nextConfig.modelPath = effectivePrevModel;
          if (shortModelTitle) nextTitle = shortModelTitle;
        }
        if (n.data.kind === "task_input" && hasRealPrevWorkspace) {
          nextConfig.workspace = prevWorkspace;
        }
        return {
          ...n,
          data: { ...n.data, title: nextTitle, config: nextConfig, status: "idle" },
        };
      }),
      edges: structuredClone(tpl.edges),
    });
    set((state) => ({
      harnessTabs: state.harnessTabs.map((tab) =>
        tab.id === state.activeHarnessTabId ? snapshotActiveTab(state) : tab
      ),
    }));
  },
});