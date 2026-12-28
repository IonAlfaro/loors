import type { StateCreator } from "zustand";
import { NODE_BLUEPRINTS, type LoorsFlowEdge, type LoorsFlowNode } from "../types/graph.ts";
import { HARNESS_TEMPLATES } from "../templates/harnesses.ts";
import { graphDocumentHistory } from "./graphCanvasSlice.ts";
import { freeName } from "../lib/freeName.ts";
import { snapshotActiveTab } from "./harnessRunState.ts";
import { takenWorkflowNames } from "./harnessTabsSlice.ts";
import type { GraphStoreState } from "./useGraphStore";

type WorkflowLifecycleActions = Pick<GraphStoreState, "newWorkflow" | "loadTemplate" | "setWorkflowName">;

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
  newWorkflow: () => {
    if (!get().activeHarnessTabId) get().createHarnessTab();
    const prevNodes = get().nodes;
    const storeActiveModel = get().activeModelPath.trim();
    const prevNodeModel = String(
      prevNodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
    ).trim();
    const effectiveModel =
      storeActiveModel ||
      (prevNodeModel && prevNodeModel !== "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf"
        ? prevNodeModel
        : "");
    const shortModelTitle =
      effectiveModel.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "Model";
    const prevWorkspace = String(
      prevNodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? "."
    );

    const baseNodes: LoorsFlowNode[] = [
      {
        id: "in-1",
        type: "loorsNode",
        position: { x: 40, y: 160 },
        data: {
          kind: "task_input",
          title: "Task Input",
          status: "idle",
          config: {
            workspace: prevWorkspace,
            prompt: "",
          },
        },
      },
      {
        id: "model-1",
        type: "loorsNode",
        position: { x: 40, y: 360 },
        data: {
          kind: "local_model",
          title: shortModelTitle,
          status: "idle",
          config: {
            ...NODE_BLUEPRINTS.local_model.defaultConfig,
            modelPath: effectiveModel,
            maxTokens: 0,
          },
        },
      },
      {
        id: "agent-1",
        type: "loorsNode",
        position: { x: 360, y: 160 },
        data: {
          kind: "agent",
          title: "Agent",
          status: "idle",
          config: {
            ...NODE_BLUEPRINTS.agent.defaultConfig,
            maxSteps: 0,
          },
        },
      },
      {
        id: "out-1",
        type: "loorsNode",
        position: { x: 680, y: 160 },
        data: {
          kind: "output",
          title: "Output",
          status: "idle",
          config: { label: "Completado" },
        },
      },
    ];

    const baseEdges: LoorsFlowEdge[] = [
      { id: "e-in-agent", source: "in-1", sourceHandle: "exec", target: "agent-1", targetHandle: "exec" },
      {
        id: "e-model-agent",
        source: "model-1",
        sourceHandle: "model_ref",
        target: "agent-1",
        targetHandle: "model_ref",
        style: { stroke: "#a855f7", strokeDasharray: "5 4" },
      },
      { id: "e-agent-out", source: "agent-1", sourceHandle: "exec", target: "out-1", targetHandle: "exec" },
    ];

    graphDocumentHistory.delete(get().activeHarnessTabId);
    get().bumpArchitectEpoch(get().activeHarnessTabId);
    set({
      workflowName: "nuevo-flujo",
      nodes: baseNodes,
      edges: baseEdges,
      selectedNodeId: null,
      runStatus: "idle",
      runSummary: null,
      pendingGate: null,
      harnessTabs: get().harnessTabs.map((t) =>
        t.id === get().activeHarnessTabId
          ? { ...t, workflowName: "nuevo-flujo", runStatus: "idle", pendingGate: null }
          : t
      ),
    });
  },

  loadTemplate: (templateId, useDemo = false) => {
    const tpl = HARNESS_TEMPLATES.find((t) => t.id === templateId);
    if (!tpl) return;
    const prevNodes = get().nodes;
    const storeActiveModel = get().activeModelPath.trim();
    const prevNodeModel = String(
      prevNodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
    ).trim();
    const effectivePrevModel =
      storeActiveModel ||
      (prevNodeModel && prevNodeModel !== "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf"
        ? prevNodeModel
        : "");
    const shortModelTitle =
      effectivePrevModel.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "";
    const prevWorkspace = String(
      prevNodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? ""
    );
    const hasRealPrevWorkspace =
      prevWorkspace.trim().length > 0 && prevWorkspace.trim() !== ".";

    const graph = useDemo && tpl.demo ? tpl.demo : tpl;
    get().createHarnessTab();
    set({
      workflowName: freeName(useDemo && tpl.demo ? `${tpl.id}-demo` : tpl.id, takenWorkflowNames(get(), get().activeHarnessTabId)),
      dirty: true,
      nodes: structuredClone(graph.nodes).map((n) => {
        const nextConfig = { ...n.data.config };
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
      edges: structuredClone(graph.edges),
    });
    set((state) => ({
      harnessTabs: state.harnessTabs.map((tab) =>
        tab.id === state.activeHarnessTabId ? snapshotActiveTab(state) : tab
      ),
    }));
  },
});