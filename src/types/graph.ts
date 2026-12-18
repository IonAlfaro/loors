import type { Edge, Node } from "@xyflow/react";
import workflowContract from "./workflow-contract.json" with { type: "json" };

import { getDispatcherRoutes } from "./graph/dispatcher.ts";
export * from "./graph/dispatcher.ts";
export * from "./graph/blueprints.ts";
export * from "./graph/validation.ts";
export * from "./graph/modelMeta.ts";

import type { NodeRunStatus } from "./graph/events.ts";
export * from "./graph/events.ts";
export * from "./graph/models.ts";
export * from "./graph/agent.ts";
export * from "./graph/runtime.ts";
export type LoorsNodeKind =
  | "task_input"
  | "trigger"
  | "workspace"
  | "local_model"
  | "skill"
  | "mcp_server"
  | "agent"
  | "shell"
  | "condition"
  | "loop_guard"
  | "for_each"
  | "json_validator"
  | "verifier"
  | "research_state"
  | "kernel"
  | "knowledge_ingest"
  | "parallel_map"
  | "select"
  | "data_transform"
  | "create_excel"
  | "create_csv"
  | "excel_rows"
  | "cloud_file"
  | "create_word"
  | "create_pdf"
  | "read_document"
  | "compare_documents"
  | "git_checkpoint"
  | "context_compactor"
  | "human_gate"
  | "memory_file"
  | "knowledge_rag"
  | "llm_judge"
  | "llm_dispatcher"
  | "email"
  | "http_request"
  | "database"
  | "parallel_fanout"
  | "swarm"
  | "subgraph"
  | "custom"
  | "notify"
  | "output";

export type PortKind =
  | "exec"
  | "model"
  | "skill"
  | "mcp"
  | "data"
  | "true"
  | "false"
  | "retry";

export interface PortSpec {
  id: string;
  label: string;
  kind: PortKind;
}

export interface GraphValidationIssue {
  nodeId: string;
  title: string;
  message: string;
  port?: { direction: "input" | "output"; id: string };
  field?:
    | "url"
    | "workflowPath"
    | "sources"
    | "code"
    | "customNodeId"
    | "expression"
    | "botToken"
    | "allowedChatId"
    | "slackAppToken"
    | "slackAllowedChannels"
    | "webhookToken"
    | "cronExpr"
    | "emailAuthToken"
    | "emailPollUrl"
    | "imapHost"
    | "imapUser"
    | "imapPassword"
    | "smtpHost"
    | "emailTo"
    | "workspace"
    | "modelPath"
    | "command";
}

export function isResourceKind(kind: LoorsNodeKind): boolean {
  return (workflowContract.resourceKinds as string[]).includes(kind);
}

export interface LoorsNodeData extends Record<string, unknown> {
  kind: LoorsNodeKind;
  title: string;
  status: NodeRunStatus;
  statusMessage?: string | null;
  config: Record<string, unknown>;
}

export type LoorsFlowNode = Node<LoorsNodeData, "loorsNode">;
export type LoorsFlowEdge = Edge;

export interface LoorsWorkflowFile {
  schemaVersion: 1;
  name: string;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
}

export function workflowRevision({ name, nodes, edges }: LoorsWorkflowFile): string {
  return JSON.stringify({
    name,
    nodes: nodes.map(({ selected, dragging, resizing, measured, data: { status, ...data }, ...node }) => ({
      ...node,
      data,
    })),
    edges: edges.map(({ selected, ...edge }) => edge),
  });
}

/** UI language saved by the app, for messages produced outside React components. */
function uiSpanish(): boolean {
  return typeof window !== "undefined" && window.localStorage?.getItem("loors_locale") === "es";
}

export function parseWorkflowJson(raw: string): LoorsWorkflowFile {
  const parsed: unknown = JSON.parse(raw);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(uiSpanish() ? "El workflow debe ser un objeto JSON." : "The workflow must be a JSON object.");
  }
  const input = parsed as Record<string, unknown>;
  if (!Array.isArray(input.nodes) || !Array.isArray(input.edges)) {
    throw new Error(uiSpanish()
      ? "El JSON no contiene arrays válidos de 'nodes' y 'edges'."
      : "The JSON has no valid 'nodes' and 'edges' arrays.");
  }
  if (input.name !== undefined && typeof input.name !== "string") {
    throw new Error(uiSpanish() ? "El nombre del workflow debe ser texto." : "Workflow name must be a string.");
  }
  if (input.nodes.length > 512 || input.edges.length > 4096) {
    throw new Error(uiSpanish() ? "El workflow supera el límite de nodos o conexiones." : "Workflow exceeds the node or connection limit.");
  }
  const currentVersion = workflowContract.schemaVersion as 1;
  const version = input.schemaVersion === undefined ? currentVersion : input.schemaVersion;
  const unsupportedVersion = uiSpanish()
    ? `Versión de workflow no compatible: ${String(version)}. Esta versión de Loors admite la 1.`
    : `Unsupported workflow version: ${String(version)}. This Loors version supports 1.`;
  if (!Number.isInteger(version) || version !== currentVersion) throw new Error(unsupportedVersion);

  const knownNodes = workflowContract.nodes as Record<string, { inputs: string[]; outputs: string[]; dynamicOutputs?: string }>;
  const ids = new Set<string>();
  for (const [index, rawNode] of input.nodes.entries()) {
    if (!rawNode || typeof rawNode !== "object" || Array.isArray(rawNode)) {
      throw new Error(uiSpanish() ? `Nodo inválido en posición ${index}.` : `Invalid node at position ${index}.`);
    }
    const node = rawNode as Record<string, unknown>;
    const data = node.data && typeof node.data === "object" && !Array.isArray(node.data)
      ? node.data as Record<string, unknown>
      : null;
    if (!data || typeof data.kind !== "string" || typeof data.title !== "string") {
      throw new Error(uiSpanish() ? `El nodo #${index + 1} debe incluir tipo y título.` : `Node #${index + 1} must include a kind and title.`);
    }
    const id = typeof node.id === "string" ? node.id : "";
    const kind = data.kind;
    const title = data.title.trim() ? data.title : id || `#${index + 1}`;
    // eslint-disable-next-line no-control-regex -- control characters are exactly what is rejected
    if (!id || id.length > 256 || /[\u0000-\u001f\u007f-\u009f]/.test(id) || ids.has(id)) {
      throw new Error(uiSpanish() ? `Identificador inválido o duplicado en el nodo '${title}'.` : `Invalid or duplicate ID on node '${title}'.`);
    }
    ids.add(id);
    if (!knownNodes[kind]) {
      throw new Error(uiSpanish() ? `El nodo '${title}' tiene un tipo desconocido: '${kind}'.` : `Node '${title}' has unknown type '${kind}'.`);
    }
    if (data.config !== undefined && (!data.config || typeof data.config !== "object" || Array.isArray(data.config))) {
      throw new Error(uiSpanish() ? `La configuración del nodo '${title}' debe ser un objeto.` : `Configuration for node '${title}' must be an object.`);
    }
  }
  const configBytes = input.nodes.reduce((total, node) => {
    const data = (node as Record<string, unknown>).data as Record<string, unknown>;
    return total + new TextEncoder().encode(JSON.stringify(data.config ?? {})).byteLength;
  }, 0);
  if (configBytes > 4 * 1024 * 1024) {
    throw new Error(uiSpanish() ? "La configuración del workflow supera el límite de tamaño." : "Workflow configuration exceeds the size limit.");
  }

  const edgeIds = new Set<string>();
  const usedFlowOutputs = new Set<string>();
  const nodesById = new Map((input.nodes as Array<Record<string, unknown>>).map((node) => [String(node.id), node]));
  for (const [index, rawEdge] of input.edges.entries()) {
    if (!rawEdge || typeof rawEdge !== "object" || Array.isArray(rawEdge)) {
      throw new Error(uiSpanish() ? `Conexión inválida en posición ${index}.` : `Invalid connection at position ${index}.`);
    }
    const edge = rawEdge as Record<string, unknown>;
    const source = typeof edge.source === "string" ? edge.source : "";
    const target = typeof edge.target === "string" ? edge.target : "";
    const sourceNode = nodesById.get(source);
    const targetNode = nodesById.get(target);
    if (!sourceNode || !targetNode) {
      throw new Error(uiSpanish() ? `La conexión '${String(edge.id ?? index)}' apunta a un nodo inexistente.` : `Connection '${String(edge.id ?? index)}' references a missing node.`);
    }
    const edgeId = typeof edge.id === "string" ? edge.id : "";
    if (!edgeId || edgeIds.has(edgeId)) {
      throw new Error(uiSpanish() ? `Identificador de conexión inválido o duplicado: '${edgeId}'.` : `Invalid or duplicate connection ID: '${edgeId}'.`);
    }
    edgeIds.add(edgeId);
    const sourceData = sourceNode.data as Record<string, unknown>;
    const targetData = targetNode.data as Record<string, unknown>;
    const sourceKind = String(sourceData.kind);
    const targetKind = String(targetData.kind);
    const sourceContract = knownNodes[sourceKind];
    const targetContract = knownNodes[targetKind];
    if (edge.sourceHandle != null && typeof edge.sourceHandle !== "string" || edge.targetHandle != null && typeof edge.targetHandle !== "string") {
      throw new Error(uiSpanish() ? `La conexión '${edgeId}' tiene un puerto inválido.` : `Connection '${edgeId}' has an invalid port.`);
    }
    const sourcePort = typeof edge.sourceHandle === "string" ? edge.sourceHandle : "exec";
    const targetPort = typeof edge.targetHandle === "string" ? edge.targetHandle : "exec";
    const sourceConfig = sourceData.config && typeof sourceData.config === "object" && !Array.isArray(sourceData.config)
      ? sourceData.config as Record<string, unknown>
      : {};
    const dynamicSourcePorts = sourceContract.dynamicOutputs === "dispatcherRoutes"
      ? getDispatcherRoutes(sourceConfig).map((route) => route.id)
      : [];
    const hasFlowPort = sourceContract.inputs.includes("exec") || sourceContract.outputs.includes("exec");
    const implicitError = workflowContract.implicitErrorOutputForFlowNodes && hasFlowPort ? ["error"] : [];
    if (![...sourceContract.outputs, ...dynamicSourcePorts, ...implicitError].includes(sourcePort)) {
      throw new Error(uiSpanish() ? `La conexión usa el puerto '${sourcePort}', que no existe en '${String(sourceData.title ?? source)}'.` : `Connection uses port '${sourcePort}', which does not exist on '${String(sourceData.title ?? source)}'.`);
    }
    if (!targetContract.inputs.includes(targetPort)) {
      throw new Error(uiSpanish() ? `La conexión usa el puerto '${targetPort}', que no existe en '${String(targetData.title ?? target)}'.` : `Connection uses port '${targetPort}', which does not exist on '${String(targetData.title ?? target)}'.`);
    }
    const isResource = sourcePort.endsWith("_ref") || targetPort.endsWith("_ref");
    if (isResource && sourcePort !== targetPort) {
      throw new Error(uiSpanish() ? `Puertos de recurso incompatibles: '${sourcePort}' → '${targetPort}'.` : `Incompatible resource ports: '${sourcePort}' → '${targetPort}'.`);
    }
    if (!isResource) {
      const key = `${source}:${sourcePort}`;
      if (usedFlowOutputs.has(key)) {
        throw new Error(uiSpanish() ? `El puerto '${sourcePort}' de '${String(sourceData.title ?? source)}' tiene varias salidas.` : `Port '${sourcePort}' on '${String(sourceData.title ?? source)}' has multiple connections.`);
      }
      usedFlowOutputs.add(key);
    }
  }

  return {
    schemaVersion: currentVersion,
    name:
      typeof input.name === "string" && input.name.trim()
        ? input.name
        : "imported-workflow",
    nodes: (input.nodes as Array<LoorsFlowNode>).map((node) => ({ ...node, type: "loorsNode" })),
    edges: input.edges as LoorsFlowEdge[],
  };
}

export interface LoorsNodeUpdate {
  id: string;
  title?: string;
  position?: { x: number; y: number };
  config?: Record<string, unknown>;
  /** Some local LLMs mirror the React Flow node shape (`data: { title, config }`). */
  data?: {
    title?: string;
    config?: Record<string, unknown>;
  };
}

export type LoorsEdgeRemoveSpec =
  | string
  | {
      id?: string;
      source?: string;
      target?: string;
      sourceHandle?: string;
      targetHandle?: string;
    };

export interface LoorsGraphPatch {
  patch: true;
  summary?: string;
  rename?: string;
  updateNodes?: LoorsNodeUpdate[];
  addNodes?: LoorsFlowNode[];
  removeNodes?: string[];
  addEdges?: LoorsFlowEdge[];
  removeEdges?: LoorsEdgeRemoveSpec[];
}

export function parseGraphPatch(raw: string): LoorsGraphPatch | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }
  const obj = parsed as Record<string, unknown>;
  const hasPatchOps =
    obj.patch === true ||
    Array.isArray(obj.updateNodes) ||
    Array.isArray(obj.addNodes) ||
    Array.isArray(obj.removeNodes) ||
    Array.isArray(obj.addEdges) ||
    Array.isArray(obj.removeEdges) ||
    (obj.patch === true && typeof obj.rename === "string");

  if (!hasPatchOps) return null;
  // If it's actually a full workflow file (has nodes & edges arrays), let parseWorkflowJson handle it
  if (Array.isArray(obj.nodes) && Array.isArray(obj.edges) && obj.patch !== true) {
    return null;
  }

  return {
    patch: true,
    summary: typeof obj.summary === "string" ? obj.summary.trim() : undefined,
    rename: typeof obj.rename === "string" && obj.rename.trim() ? obj.rename.trim() : undefined,
    updateNodes: Array.isArray(obj.updateNodes)
      ? (obj.updateNodes as LoorsNodeUpdate[]).filter((u) => u && typeof u.id === "string")
      : undefined,
    addNodes: Array.isArray(obj.addNodes)
      ? (obj.addNodes as LoorsFlowNode[]).filter((n) => n && typeof n.id === "string" && n.data?.kind)
      : undefined,
    removeNodes: Array.isArray(obj.removeNodes)
      ? (obj.removeNodes as unknown[]).filter((x): x is string => typeof x === "string")
      : undefined,
    addEdges: Array.isArray(obj.addEdges)
      ? (obj.addEdges as LoorsFlowEdge[]).filter(
          (e) => e && typeof e.source === "string" && typeof e.target === "string"
        )
      : undefined,
    removeEdges: Array.isArray(obj.removeEdges)
      ? (obj.removeEdges as LoorsEdgeRemoveSpec[])
      : undefined,
  };
}

export function applyGraphPatch(
  current: LoorsWorkflowFile,
  patch: LoorsGraphPatch
): LoorsWorkflowFile {
  const removeNodeSet = new Set(patch.removeNodes ?? []);
  let nextNodes: LoorsFlowNode[] = current.nodes
    .filter((n) => !removeNodeSet.has(n.id))
    .map((n) => ({
      ...n,
      position: { ...n.position },
      data: {
        ...n.data,
        config: { ...(n.data.config ?? {}) },
      },
    }));

  // 1. Update existing nodes (shallow-merge config, supporting both flat and nested `data` shapes)
  if (patch.updateNodes && patch.updateNodes.length > 0) {
    const updateMap = new Map(patch.updateNodes.map((u) => [u.id, u]));
    nextNodes = nextNodes.map((n) => {
      const upd = updateMap.get(n.id);
      if (!upd) return n;
      const nextTitle =
        (typeof upd.title === "string" && upd.title.trim()) ||
        (typeof upd.data?.title === "string" && upd.data.title.trim()) ||
        n.data.title;
      const mergedConfig = {
        ...n.data.config,
        ...(upd.data?.config ?? {}),
        ...(upd.config ?? {}),
      };
      return {
        ...n,
        position: upd.position
          ? { x: Number(upd.position.x) || 0, y: Number(upd.position.y) || 0 }
          : n.position,
        data: {
          ...n.data,
          title: nextTitle,
          config: mergedConfig,
        },
      };
    });
  }

  // 2. Add new nodes (avoiding duplicate IDs)
  if (patch.addNodes && patch.addNodes.length > 0) {
    const maxX = nextNodes.reduce((acc, n) => Math.max(acc, n.position?.x ?? 0), 80);
    let offsetIdx = 0;
    for (const rawNode of patch.addNodes) {
      const existingIdx = nextNodes.findIndex((n) => n.id === rawNode.id);
      const pos =
        rawNode.position &&
        typeof rawNode.position.x === "number" &&
        typeof rawNode.position.y === "number"
          ? rawNode.position
          : { x: maxX + 300 * (offsetIdx + 1), y: 200 };
      offsetIdx += 1;
      const normalized: LoorsFlowNode = {
        ...rawNode,
        type: "loorsNode",
        position: pos,
        data: {
          ...rawNode.data,
          status: "idle",
          config: { ...(rawNode.data?.config ?? {}) },
        },
      };
      if (existingIdx >= 0) {
        nextNodes[existingIdx] = normalized;
      } else {
        nextNodes.push(normalized);
      }
    }
  }

  // 3. Remove edges (explicit removals + edges attached to removed nodes)
  const removeSpecs = patch.removeEdges ?? [];
  const nextEdges: LoorsFlowEdge[] = current.edges.filter((e) => {
    if (removeNodeSet.has(e.source) || removeNodeSet.has(e.target)) {
      return false;
    }
    for (const spec of removeSpecs) {
      if (typeof spec === "string") {
        if (e.id === spec) return false;
      } else if (spec && typeof spec === "object") {
        if (spec.id && e.id === spec.id) return false;
        const srcOk = !spec.source || e.source === spec.source;
        const tgtOk = !spec.target || e.target === spec.target;
        const shOk =
          !spec.sourceHandle ||
          (e.sourceHandle ?? "exec") === spec.sourceHandle;
        const thOk =
          !spec.targetHandle ||
          (e.targetHandle ?? "exec") === spec.targetHandle;
        if ((spec.source || spec.target) && srcOk && tgtOk && shOk && thOk) {
          return false;
        }
      }
    }
    return true;
  });

  // 4. Add new edges (deduplicated, preserving model_ref styling)
  if (patch.addEdges && patch.addEdges.length > 0) {
    const validNodeIds = new Set(nextNodes.map((n) => n.id));
    for (const rawEdge of patch.addEdges) {
      if (!validNodeIds.has(rawEdge.source) || !validNodeIds.has(rawEdge.target)) {
        continue;
      }
      const dup = nextEdges.some(
        (e) =>
          (rawEdge.id && e.id === rawEdge.id) ||
          (e.source === rawEdge.source &&
            e.target === rawEdge.target &&
            (e.sourceHandle ?? "exec") === (rawEdge.sourceHandle ?? "exec") &&
            (e.targetHandle ?? "exec") === (rawEdge.targetHandle ?? "exec"))
      );
      if (dup) continue;
      const isModelRef =
        rawEdge.sourceHandle === "model_ref" || rawEdge.targetHandle === "model_ref";
      nextEdges.push({
        ...rawEdge,
        id:
          rawEdge.id ||
          `e-${rawEdge.source}-${rawEdge.target}-${Math.random().toString(36).slice(2, 6)}`,
        ...(isModelRef && !rawEdge.style
          ? { style: { stroke: "#a855f7", strokeDasharray: "5 4" } }
          : {}),
      });
    }
  }

  return {
    schemaVersion: 1,
    name: patch.rename || current.name,
    nodes: nextNodes,
    edges: nextEdges,
  };
}

export function summarizeGraphPatch(patch: LoorsGraphPatch, locale: "es" | "en"): string {
  const parts: string[] = [];
  const addedN = patch.addNodes?.length ?? 0;
  const updatedN = patch.updateNodes?.length ?? 0;
  const removedN = patch.removeNodes?.length ?? 0;
  const addedE = patch.addEdges?.length ?? 0;
  const removedE = patch.removeEdges?.length ?? 0;

  if (addedN > 0) parts.push(locale === "es" ? `+${addedN} nodo${addedN > 1 ? "s" : ""}` : `+${addedN} node${addedN > 1 ? "s" : ""}`);
  if (updatedN > 0) parts.push(locale === "es" ? `~${updatedN} editado${updatedN > 1 ? "s" : ""}` : `~${updatedN} updated`);
  if (removedN > 0) parts.push(locale === "es" ? `-${removedN} eliminado${removedN > 1 ? "s" : ""}` : `-${removedN} removed`);
  if (addedE > 0) parts.push(locale === "es" ? `+${addedE} conexión${addedE > 1 ? "es" : ""}` : `+${addedE} edge${addedE > 1 ? "s" : ""}`);
  if (removedE > 0) parts.push(locale === "es" ? `-${removedE} conexión${removedE > 1 ? "es" : ""}` : `-${removedE} edge${removedE > 1 ? "s" : ""}`);
  if (patch.rename) parts.push(locale === "es" ? "renombrar" : "rename");

  return parts.join(", ") || (locale === "es" ? "parche" : "patch");
}
