/** Exports a workflow to a file and brings one in. */
import { LEGACY_EXAMPLE_MODEL_PATH } from "../lib/modelSelection.ts";

import type { StateCreator } from "zustand";
import { remoteCloudModelsInNodes } from "../types/graph.ts";
import { graphDocumentHistory } from "./graphCanvasSlice.ts";
import type { GraphStoreState } from "./useGraphStore";

type WorkflowIoActions = Pick<GraphStoreState, "exportWorkflow" | "importWorkflow">;

function withoutKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  if (!(key in record)) return record;
  const { [key]: _removed, ...rest } = record;
  return rest;
}

export const createWorkflowIoSlice: StateCreator<GraphStoreState, [], [], WorkflowIoActions> = (set, get) => ({
  exportWorkflow: () => ({
    schemaVersion: 1,
    name: get().workflowName,
    nodes: get().nodes,
    edges: get().edges,
  }),

  importWorkflow: (file, libraryName, opts) => {
    // Only the Designer rewrites the open harness in place (it passes `preserveModels`).
    // Anything else (library, file, paste, drop) is a different harness and gets its own
    // tab; overwriting the active one would orphan a run still going in it.
    if (!get().activeHarnessTabId || !opts?.preserveModels) get().createHarnessTab();
    graphDocumentHistory.delete(get().activeHarnessTabId);
    // The Designer applies its own proposals with `preserveModels`; anything else is a different workflow.
    if (!opts?.preserveModels) get().bumpArchitectEpoch(get().activeHarnessTabId);
    const activeModel = get().activeModelPath.trim();
    const shortModelTitle =
      activeModel.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "";
    const resolvedName = file.name || "imported-workflow";
    const resolvedLib = opts?.preserveLibraryLink
      ? (libraryName ?? get().savedLibraryName ?? null)
      : (libraryName ?? null);
    // Only publishing puts a sub-workflow inside its step; a file must not carry steps that
    // the editor does not show.
    const nodes = (file.nodes || []).map((n) => {
      if (!n.data?.config || !("workflowGraph" in n.data.config)) return n;
      const { workflowGraph: _carried, ...config } = n.data.config;
      return { ...n, data: { ...n.data, config } };
    });
    const nextNodes = nodes.map((n) => {
      const explicitModelPath = String(n.data?.config?.modelPath ?? "").trim();
      const shouldOverrideModel =
        !opts?.preserveModels &&
        n.data.kind === "local_model" &&
        activeModel &&
        (!explicitModelPath || explicitModelPath === LEGACY_EXAMPLE_MODEL_PATH);
      if (shouldOverrideModel) {
        return {
          ...n,
          type: "loorsNode" as const,
          data: {
            ...n.data,
            title: shortModelTitle || n.data.title,
            config: { ...n.data.config, modelPath: activeModel },
            status: "idle" as const,
          },
        };
      }
      return {
        ...n,
        type: "loorsNode" as const,
        data: { ...n.data, status: "idle" as const },
      };
    });
    // Only the models the file itself names count: a model filled in from the
    // user's own active selection above is the user's choice, not the file's.
    // Patches and restores keep whatever review the tab already had.
    const tabId = get().activeHarnessTabId;
    const externalCloud = opts?.external ? remoteCloudModelsInNodes(file.nodes || []) : [];
    const cloudReviewByTab =
      externalCloud.length > 0
        ? { ...get().cloudReviewByTab, [tabId]: externalCloud }
        : opts?.preserveSelection
          ? get().cloudReviewByTab
          : withoutKey(get().cloudReviewByTab, tabId);
    const prevSelected = get().selectedNodeId;
    const nextSelected =
      opts?.preserveSelection && prevSelected && nextNodes.some((n) => n.id === prevSelected)
        ? prevSelected
        : null;
    set({
      cloudReviewByTab,
      workflowName: resolvedName,
      savedLibraryName: resolvedLib,
      dirty: opts?.dirty ?? false,
      nodes: nextNodes,
      edges: file.edges || [],
      selectedNodeId: nextSelected,
      runStatus: "idle",
      activeRunId: null,
      nodeResults: {},
      runSummary: null,
      pendingGates: [],
      harnessTabs: get().harnessTabs.map((t) =>
        t.id === get().activeHarnessTabId
          ? {
              ...t,
              workflowName: resolvedName,
              savedLibraryName: resolvedLib,
              dirty: opts?.dirty ?? false,
              runStatus: "idle",
              activeRunId: null,
              nodeResults: {},
              pendingGates: [],
            }
          : t
      ),
    });
  },
});