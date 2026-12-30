import { addEdge, applyEdgeChanges, applyNodeChanges } from "@xyflow/react";
import type { StateCreator } from "zustand";
import { getDispatcherRoutes, isResourceKind, NODE_BLUEPRINTS, startingConfig, type LoorsFlowEdge, type LoorsFlowNode } from "../types/graph.ts";
import { GraphDocumentHistory, type GraphDocumentSnapshot } from "./graphDocumentHistory.ts";
import type { GraphStoreState } from "./useGraphStore";
import { tr } from "../translations/translate.ts";

type GraphEdit = Partial<GraphDocumentSnapshot & Pick<GraphStoreState, "selectedNodeId">>;
type GraphCanvasActions = Pick<GraphStoreState,
  | "onNodesChange" | "onEdgesChange" | "onConnect" | "addNode" | "addNodeConnected" | "autoLayout"
  | "deleteNode" | "deleteGraphElements" | "duplicateNode" | "addCustomNodeToCanvas" | "attachResourceToNode" | "undoGraphEdit" | "redoGraphEdit" | "updateNodeTitle" | "updateNodeConfig" | "setNodeModel"
>;
type VisiblePorts = { inputs: { id: string }[]; outputs: { id: string; kind?: string }[] };
type GetVisibleNodePorts = (id: string, data: LoorsFlowNode["data"], edges: LoorsFlowEdge[]) => VisiblePorts;

/** Two nodes added in the same millisecond need different ids. */
const newNodeId = (prefix: string) =>
  `${prefix}-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** The name of a model as a node title: `cloud::provider::model` or the path of a file. */
export function modelTitle(modelPath: string): string {
  return modelPath.startsWith("cloud::")
    ? modelPath.split("::").slice(2).join("::")
    : modelPath.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") ?? "";
}

/** Whether a Model node still has no model chosen: empty, or the example it is created with. */
export function lacksModel(node: LoorsFlowNode): boolean {
  if (node.data.kind !== "local_model") return false;
  const path = String(node.data.config.modelPath ?? "").trim();
  return !path || path === NODE_BLUEPRINTS.local_model.defaultConfig.modelPath;
}

export const graphDocumentHistory = new GraphDocumentHistory();

export const createGraphCanvasSlice = (getVisibleNodePorts: GetVisibleNodePorts): StateCreator<GraphStoreState, [], [], GraphCanvasActions> => (set, get) => {
  const graphSnapshot = ({ nodes, edges }: Pick<GraphStoreState, "nodes" | "edges">): GraphDocumentSnapshot => ({ nodes, edges });
  const editGraph = (patch: GraphEdit, before?: GraphDocumentSnapshot, field?: string) => {
    const state = get();
    graphDocumentHistory.record(state.activeHarnessTabId, graphSnapshot(state), before, field);
    set({ ...patch, dirty: true });
  };
  const restoreGraphEdit = (direction: "undo" | "redo") => {
    const state = get();
    const snapshot = graphDocumentHistory.restore(state.activeHarnessTabId, direction, graphSnapshot(state));
    if (!snapshot) return;
    const liveNodes = new Map(state.nodes.map((node) => [node.id, node]));
    const selectedEdges = new Set(state.edges.filter((edge) => edge.selected).map((edge) => edge.id));
    set({
      nodes: snapshot.nodes.map((node) => {
        const live = liveNodes.get(node.id);
        return {
          ...node,
          dragging: false,
          selected: live?.selected ?? false,
          data: { ...node.data, status: live?.data.status ?? "idle", statusMessage: live?.data.statusMessage ?? null },
        };
      }),
      edges: snapshot.edges.map((edge) => ({ ...edge, selected: selectedEdges.has(edge.id) })),
      selectedNodeId: state.selectedNodeId && snapshot.nodes.some((node) => node.id === state.selectedNodeId)
        ? state.selectedNodeId
        : null,
      dirty: true,
    });
  };

  return {
  onNodesChange: (changes) => {
    const state = get();
    const nodes = applyNodeChanges(changes, state.nodes);
    const positions = changes.filter((change) => change.type === "position");
    const moved = positions.some((change) => {
      const previous = state.nodes.find((node) => node.id === change.id)?.position;
      return previous && change.position
        && (previous.x !== change.position.x || previous.y !== change.position.y);
    });
    if (moved && positions.some((change) => change.dragging === true)) {
      graphDocumentHistory.beginDrag(state.activeHarnessTabId, graphSnapshot(state));
    }

    if (graphDocumentHistory.isDragging(state.activeHarnessTabId) && positions.some((change) => change.dragging === false)) {
      const before = graphDocumentHistory.takeDragStart(state.activeHarnessTabId);
      if (!before) {
        set({ nodes });
        return;
      }
      const originalPositions = new Map(before.nodes.map((node) => [node.id, node.position]));
      if (nodes.some((node) => {
        const original = originalPositions.get(node.id);
        return original && (original.x !== node.position.x || original.y !== node.position.y);
      })) {
        editGraph({ nodes }, before);
        return;
      }
    } else if (changes.some((change) => change.type === "add" || change.type === "remove" || change.type === "replace")
      || (moved && !graphDocumentHistory.isDragging(state.activeHarnessTabId))) {
      editGraph({ nodes });
      return;
    }
    set({ nodes });
  },

  onEdgesChange: (changes) => {
    const edges = applyEdgeChanges(changes, get().edges);
    if (changes.some((change) => change.type !== "select")) {
      editGraph({ edges });
      return;
    }
    set({ edges });
  },

  onConnect: (connection) => {
    const isRetry =
      connection.sourceHandle === "retry" || connection.targetHandle === "feedback";
    const isModel =
      connection.sourceHandle === "model_ref" || connection.targetHandle === "model_ref";
    const isSkill =
      connection.sourceHandle === "skill_ref" || connection.targetHandle === "skill_ref";
    const isMcp =
      connection.sourceHandle === "mcp_ref" || connection.targetHandle === "mcp_ref";
    const isWorkspace =
      connection.sourceHandle === "workspace_ref" || connection.targetHandle === "workspace_ref";
    const isKnowledge =
      connection.sourceHandle === "knowledge_ref" || connection.targetHandle === "knowledge_ref";

    const nextEdge: LoorsFlowEdge = {
      ...connection,
      id: `e-${connection.source}-${connection.sourceHandle ?? "out"}-${connection.target}-${connection.targetHandle ?? "in"}-${Date.now()}`,
      animated: isRetry,
      style: isRetry
        ? { stroke: "#22c55e", strokeWidth: 2 }
        : isModel
          ? { stroke: "#a855f7", strokeDasharray: "5 4" }
          : isSkill
            ? { stroke: "#2dd4bf", strokeDasharray: "5 4" }
            : isMcp
              ? { stroke: "#fb923c", strokeDasharray: "5 4" }
              : isWorkspace
                ? { stroke: "#0ea5e9", strokeDasharray: "5 4" }
                : isKnowledge
                  ? { stroke: "#06b6d4", strokeDasharray: "5 4" }
                  : undefined,
    };

    const currentEdges = get().edges;
    const edges = addEdge(nextEdge, currentEdges);
    if (edges !== currentEdges) editGraph({ edges });
  },

  addNode: (kind, position) => {
    // Nothing is loaded: there is no document to add to.
    if (!get().activeHarnessTabId) return;
    const bp = NODE_BLUEPRINTS[kind];
    const count = get().nodes.length;
    const id = newNodeId(kind);
    const newNode: LoorsFlowNode = {
      id,
      type: "loorsNode",
      position: position ?? {
        x: 240 + (count % 4) * 50,
        y: 120 + (count % 4) * 45,
      },
      data: {
        kind,
        title: bp.label,
        status: "idle",
        config: startingConfig(kind, get().locale),
      },
    };
    editGraph({
      nodes: [...get().nodes, newNode],
      selectedNodeId: id,
    });
  },

  addNodeConnected: (kind, anchorId) => {
    // Nothing is loaded: there is no document to add to.
    if (!get().activeHarnessTabId) return;
    const state = get();
    const anchor = state.nodes.find((n) => n.id === (anchorId ?? state.selectedNodeId));
    if (!anchor || isResourceKind(anchor.data.kind)) {
      state.addNode(kind);
      return;
    }

    const anchorPorts = getVisibleNodePorts(anchor.id, anchor.data, state.edges);
    if (isResourceKind(kind)) {
      const refPort = { local_model: "model_ref", skill: "skill_ref", mcp_server: "mcp_ref",
        knowledge_rag: "knowledge_ref", workspace: "workspace_ref" } as const;
      const port = refPort[kind as keyof typeof refPort];
      if (port && anchorPorts.inputs.some((input) => input.id === port)) {
        state.attachResourceToNode(anchor.id, kind as keyof typeof refPort);
      } else {
        state.addNode(kind);
      }
      return;
    }

    // Place the step to the right of the anchor, below any node already there.
    const width = anchor.measured?.width ?? 228;
    const x = anchor.position.x + width + 90;
    let y = anchor.position.y;
    const occupied = (py: number) => state.nodes.some((n) =>
      Math.abs(n.position.x - x) < 200 && Math.abs(n.position.y - py) < 110);
    while (occupied(y)) y += 140;

    const bp = NODE_BLUEPRINTS[kind];
    const id = newNodeId(kind);
    const newNode: LoorsFlowNode = {
      id,
      type: "loorsNode",
      position: { x, y },
      data: { kind, title: bp.label, status: "idle", config: startingConfig(kind, state.locale) },
    };

    const usedOutputs = new Set(state.edges
      .filter((edge) => edge.source === anchor.id)
      .map((edge) => edge.sourceHandle ?? "exec"));
    const flowOutputs = anchorPorts.outputs.filter((port) =>
      !port.id.endsWith("_ref") && port.kind !== "retry" && port.kind !== "data" && !usedOutputs.has(port.id));
    const sourcePort = flowOutputs.find((port) => port.id === "exec") ?? flowOutputs[0];
    const targetPort = bp.inputs.find((port) => port.id === "exec");

    const edges = sourcePort && targetPort
      ? [...state.edges, {
          id: `e-${anchor.id}-${sourcePort.id}-${id}-exec-${Date.now()}`,
          source: anchor.id,
          sourceHandle: sourcePort.id,
          target: id,
          targetHandle: targetPort.id,
        }]
      : state.edges;

    editGraph({ nodes: [...state.nodes, newNode], edges, selectedNodeId: id });
  },

  autoLayout: () => {
    const { nodes, edges } = get();
    const resourceKinds = new Set([
      "local_model",
      "skill",
      "mcp_server",
      "workspace",
      "knowledge_rag",
    ]);
    const execNodes = nodes.filter((n) => !resourceKinds.has(n.data.kind));
    const resNodes = nodes.filter((n) => resourceKinds.has(n.data.kind));

    // BFS column assignment from task_input along non-retry edges
    const colMap = new Map<string, number>();
    const start =
      execNodes.find((n) => n.data.kind === "trigger") ??
      execNodes.find((n) => n.data.kind === "task_input") ??
      execNodes[0];
    if (start) {
      const queue: string[] = [start.id];
      colMap.set(start.id, 0);
      while (queue.length > 0) {
        const curr = queue.shift()!;
        const currCol = colMap.get(curr) ?? 0;
        for (const e of edges) {
          if (e.source === curr && e.sourceHandle !== "retry" && !colMap.has(e.target)) {
            if (!resourceKinds.has(nodes.find((n) => n.id === e.target)?.data.kind ?? "")) {
              colMap.set(e.target, currCol + 1);
              queue.push(e.target);
            }
          }
        }
      }
    }

    const colCounts = new Map<number, number>();
    const positioned = nodes.map((n) => {
      if (resourceKinds.has(n.data.kind)) {
        const idx = resNodes.findIndex((r) => r.id === n.id);
        return { ...n, position: { x: 40, y: 360 + idx * 170 } };
      }
      const col = colMap.get(n.id) ?? 1;
      const row = colCounts.get(col) ?? 0;
      colCounts.set(col, row + 1);
      return {
        ...n,
        position: { x: 40 + col * 290, y: 120 + row * 210 },
      };
    });

    if (positioned.some((node, index) =>
      node.position.x !== nodes[index].position.x || node.position.y !== nodes[index].position.y
    )) {
      editGraph({ nodes: positioned });
    }
  },

  updateNodeTitle: (id, title) => {
    const { nodes } = get();
    const target = nodes.find((node) => node.id === id);
    if (!target || target.data.title === title) return;
    editGraph({
      nodes: nodes.map((node) => node === target ? { ...node, data: { ...node.data, title } } : node),
    }, undefined, `${id}:title`);
  },

  updateNodeConfig: (id, patch, renamePort) => {
    const { nodes, edges } = get();
    const target = nodes.find((node) => node.id === id);
    if (!target || Object.entries(patch).every(([key, value]) => Object.is(target.data.config[key], value))) return;
    const nextConfig = { ...target.data.config, ...patch };
    let nextEdges = edges;
    if (target.data.kind === "llm_dispatcher" && "routes" in patch) {
      const validHandles = new Set([
        ...getDispatcherRoutes(nextConfig).map((r) => r.id),
        "fallback",
      ]);
      const renamedEdges = renamePort ? edges.map((edge) =>
        edge.source === id && edge.sourceHandle === renamePort.from
          ? { ...edge, sourceHandle: renamePort.to }
          : edge
      ) : edges;
      nextEdges = renamedEdges.filter(
        (edge) =>
          edge.source !== id ||
          !edge.sourceHandle ||
          validHandles.has(edge.sourceHandle)
      );
    }
    editGraph({
      nodes: nodes.map((node) =>
        node === target
          ? {
              ...node,
              data: {
                ...node.data,
                config: nextConfig,
              },
            }
          : node
      ),
      ...(nextEdges !== edges ? { edges: nextEdges } : {}),
      // A checkbox is a decision, and so is losing a connection: each is undone on its own.
    }, undefined, nextEdges === edges && Object.values(patch).every((value) => typeof value !== "boolean")
      ? `${id}:${Object.keys(patch).sort().join()}`
      : undefined);
  },

  setNodeModel: (id, modelPath) => {
    const { nodes } = get();
    const target = nodes.find((node) => node.id === id);
    if (!target || target.data.config.modelPath === modelPath) return;
    const data = {
      ...target.data,
      title: modelTitle(modelPath) || "Model",
      config: { ...target.data.config, modelPath },
    };
    editGraph({ nodes: nodes.map((node) => node === target ? { ...node, data } : node) });
  },

  duplicateNode: (id) => {
    const src = get().nodes.find((n) => n.id === id);
    if (!src) return;
    const copyId = newNodeId(src.data.kind);
    const copy: LoorsFlowNode = {
      ...src,
      id: copyId,
      position: { x: src.position.x + 48, y: src.position.y + 48 },
      selected: false,
      data: {
        ...src.data,
        title: tr(get().locale, "{title} (copy)", { title: src.data.title }),
        status: "idle",
        statusMessage: null,
        config: { ...src.data.config },
      },
    };
    editGraph({
      nodes: [...get().nodes, copy],
      selectedNodeId: copyId,
    });
  },

  addCustomNodeToCanvas: (def) => {
    const count = get().nodes.length;
    const id = newNodeId(`custom-${def.id}`);
    const fieldDefaults: Record<string, unknown> = {};
    for (const f of def.fields) {
      fieldDefaults[f.key] = f.fieldType === "number" ? Number(f.defaultValue || 0) : f.defaultValue;
    }
    const newNode: LoorsFlowNode = {
      id,
      type: "loorsNode",
      position: {
        x: 260 + (count % 4) * 50,
        y: 140 + (count % 4) * 45,
      },
      data: {
        kind: "custom",
        title: def.label,
        status: "idle",
        config: {
          customNodeId: def.id,
          accent: def.accent,
          runner: def.runner,
          commandTemplate: def.commandTemplate,
          promptTemplate: def.promptTemplate,
          httpMethod: def.httpMethod,
          httpUrl: def.httpUrl,
          httpHeaders: def.httpHeaders,
          httpBody: def.httpBody,
          branchOnExit: def.branchOnExit,
          customFields: def.fields,
          ...fieldDefaults,
        },
      },
    };
    editGraph({
      nodes: [...get().nodes, newNode],
      selectedNodeId: id,
    });
  },

  attachResourceToNode: (targetNodeId, resourceKind) => {
    const state = get();
    const target = state.nodes.find((n) => n.id === targetNodeId);
    if (!target) return;

    const handleMap: Record<
      "local_model" | "skill" | "mcp_server" | "knowledge_rag" | "workspace",
      { src: string; tgt: string }
    > = {
      local_model: { src: "model_ref", tgt: "model_ref" },
      skill: { src: "skill_ref", tgt: "skill_ref" },
      mcp_server: { src: "mcp_ref", tgt: "mcp_ref" },
      knowledge_rag: { src: "knowledge_ref", tgt: "knowledge_ref" },
      workspace: { src: "workspace_ref", tgt: "workspace_ref" },
    };
    const handles = handleMap[resourceKind];
    const existingAttached = state.edges.filter(
      (e) => e.target === targetNodeId && e.targetHandle?.endsWith("_ref")
    ).length;

    const bp = NODE_BLUEPRINTS[resourceKind];
    const id = newNodeId(resourceKind);
    const config = startingConfig(resourceKind, state.locale);
    if (resourceKind === "local_model" && state.activeModelPath) {
      config.modelPath = state.activeModelPath;
    }

    const newNode: LoorsFlowNode = {
      id,
      type: "loorsNode",
      position: {
        x: Math.max(20, target.position.x - 270),
        y: target.position.y + existingAttached * 125,
      },
      data: {
        kind: resourceKind,
        title: bp.label,
        status: "idle",
        config,
      },
    };
    const newEdge: LoorsFlowEdge = {
      id: `e-${id}-${targetNodeId}`,
      source: id,
      sourceHandle: handles.src,
      target: targetNodeId,
      targetHandle: handles.tgt,
      type: "smoothstep",
    };

    editGraph({
      nodes: [...state.nodes, newNode],
      edges: [...state.edges, newEdge],
      selectedNodeId: id,
    });
  },

  deleteNode: (id) => get().deleteGraphElements([id], []),

  deleteGraphElements: (nodeIds, edgeIds) => {
    const state = get();
    const removedNodes = new Set(nodeIds);
    const removedEdges = new Set(edgeIds);
    const nodes = state.nodes.filter((node) => !removedNodes.has(node.id));
    const edges = state.edges.filter((edge) =>
      !removedEdges.has(edge.id) && !removedNodes.has(edge.source) && !removedNodes.has(edge.target)
    );
    if (nodes.length === state.nodes.length && edges.length === state.edges.length) return;
    editGraph({
      nodes,
      edges,
      selectedNodeId: state.selectedNodeId && removedNodes.has(state.selectedNodeId)
        ? null
        : state.selectedNodeId,
    });
  },

  undoGraphEdit: () => restoreGraphEdit("undo"),
  redoGraphEdit: () => restoreGraphEdit("redo"),
  };
};
