import type { Edge, Node } from "@xyflow/react";
import workflowContract from "./workflow-contract.json" with { type: "json" };

import { parseGgufMetadata } from "./graph/modelMeta.ts";
import { getDispatcherRoutes } from "./graph/dispatcher.ts";
export * from "./graph/dispatcher.ts";
export * from "./graph/blueprints.ts";
export * from "./graph/validation.ts";
export * from "./graph/modelMeta.ts";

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

export type NodeRunStatus = "idle" | "running" | "success" | "error" | "paused";

export type LogStreamKind = "system" | "stdout" | "stderr" | "agent" | "thinking";

export type RunStatus =
  | "idle"
  | "running"
  | "completed"
  | "exhausted"
  | "failed"
  | "cancelled";

export interface NodeExecutionResult {
  type: "node_result";
  run_id: string;
  node_id: string;
  status: NodeRunStatus;
  iteration: number;
  step: number;
  out_port: string | null;
  value_port: string | null;
  value_preview: string | null;
  value_truncated: boolean;
}

export type EngineEvent =
  | NodeExecutionResult
  | {
      type: "run_started";
      run_id: string;
      workflow_name: string;
    }
  | {
      type: "node_status";
      run_id: string;
      node_id: string;
      status: NodeRunStatus;
      iteration: number;
      message: string | null;
    }
  | {
      type: "node_log";
      run_id: string;
      node_id: string;
      node_title: string;
      iteration: number;
      stream: LogStreamKind;
      text: string;
    }
  | {
      type: "iteration_changed";
      run_id: string;
      iteration: number;
      max_iterations: number;
    }
  | {
      type: "model_state";
      loaded: boolean;
      model_name: string | null;
      context_size: number | null;
    }
  | {
      type: "human_gate_waiting";
      request_id: string;
      run_id: string;
      node_id: string;
      node_title: string;
      iteration: number;
      message: string;
      git_diff: string;
      form_schema?: Record<string, unknown> | null;
      form_initial?: Record<string, unknown> | null;
      four_eyes?: boolean;
    }
  | {
      type: "human_gate_sla";
      request_id: string;
      run_id: string;
      node_id: string;
      node_title: string;
      stage: "reminder" | "escalated";
      message: string;
    }
  | {
      type: "swarm_agent_status";
      run_id: string;
      node_id: string;
      agent_id: string;
      agent_name: string;
      role: string;
      status: string;
      summary: string;
    }
  | {
      type: "swarm_board_message";
      run_id: string;
      node_id: string;
      seq: number;
      from: string;
      mentions: string[];
      content: string;
      timestamp: string;
    }
  | {
      type: "run_finished";
      run_id: string;
      outcome: "completed" | "exhausted" | "failed" | "cancelled";
      total_iterations: number;
      summary: string;
    };

export interface HumanGatePrompt {
  requestId: string;
  runId: string;
  nodeId: string;
  nodeTitle: string;
  iteration: number;
  message: string;
  gitDiff: string;
  /** JSON Schema of the form the reviewer must fill in to approve. */
  formSchema?: Record<string, unknown> | null;
  formInitial?: Record<string, unknown> | null;
  fourEyes?: boolean;
  /** Set once the gate has waited past its service level. */
  slaStage?: "reminder" | "escalated" | null;
}

export interface SwarmWorkerSpec {
  id: string;
  name: string;
  role: string;
  systemPrompt: string;
  modelPath: string;
  tools: string[];
  maxSteps: number;
  useWorktree?: boolean;
}

export interface SwarmAgentLiveStatus {
  nodeId: string;
  agentId: string;
  agentName: string;
  role: string;
  status: string;
  summary: string;
}

export interface SwarmBoardLiveMessage {
  id: string;
  nodeId: string;
  seq: number;
  from: string;
  mentions: string[];
  content: string;
  timestamp: string;
}

export function isLocalProjector(file: LocalModelFile): boolean {
  return file.is_projector ?? parseGgufMetadata(file.path, undefined, file.architecture).isMmproj;
}

export interface LocalModelFile {
  name: string;
  path: string;
  size_mb: number;
  architecture?: string | null;
  is_projector?: boolean;
}

export interface ModelDownloadEvent {
  repo_id: string;
  filename: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  speed_bps?: number | null;
  saved_path?: string | null;
  stage: "starting" | "downloading" | "paused" | "done" | "error" | "cancelled" | string;
  message: string;
}

/** A download that still owns its partial file and can be paused, resumed or cancelled. */
export function isDownloadInFlight(stage: string): boolean {
  return stage === "starting" || stage === "downloading" || stage === "paused";
}

export interface ModelDownloadItem extends ModelDownloadEvent {
  key: string;
  updatedAt: number;
}

export interface SkillSummary {
  name: string;
  description: string;
  path: string;
  source: string;
}

export interface McpToolInfo {
  name: string;
  description: string;
}

export interface CustomFieldDef {
  key: string;
  label: string;
  fieldType: "text" | "textarea" | "number";
  defaultValue: string;
}

export interface CustomNodeDef {
  id: string;
  label: string;
  category: string;
  accent: string;
  description: string;
  runner: "shell" | "prompt" | "http";
  commandTemplate: string;
  promptTemplate: string;
  httpMethod: string;
  httpUrl: string;
  httpHeaders: string;
  httpBody: string;
  branchOnExit: boolean;
  fields: CustomFieldDef[];
}

export interface RunLogEntry {
  id: string;
  timestamp: string;
  nodeId: string;
  nodeTitle: string;
  iteration: number;
  stream: LogStreamKind;
  text: string;
}

export type AppMode = "agent" | "harness";

export type PermissionMode = "read_only" | "ask" | "auto_review" | "full_auto";

export type ReasoningEffort = "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

export interface CloudProviderConfig {
  id: string;
  name: string;
  kind: "openai_compat" | "anthropic" | string;
  baseUrl: string;
  apiKey: string;
  models: string[];
  enabled: boolean;
}

export function isCloudModelPath(modelPath: string): boolean {
  return modelPath.trim().startsWith("cloud::");
}

export function parseCloudModelPath(
  modelPath: string
): { providerId: string; modelId: string } | null {
  if (!isCloudModelPath(modelPath)) return null;
  const parts = modelPath.trim().split("::");
  if (parts.length < 3) return null;
  const providerId = parts[1].trim();
  const modelId = parts.slice(2).join("::").trim();
  if (!providerId || !modelId) return null;
  return { providerId, modelId };
}

export function isLocalApiModelPath(modelPath: string): boolean {
  const providerId = parseCloudModelPath(modelPath)?.providerId;
  return providerId === "ollama" || providerId === "lmstudio";
}

/** Remote cloud models (not local Ollama / LM Studio) set anywhere in a graph's node configs. */
export function remoteCloudModelsInNodes(
  nodes: ReadonlyArray<{ data?: { config?: Record<string, unknown> } }>
): string[] {
  const found = new Set<string>();
  for (const node of nodes) {
    for (const value of Object.values(node.data?.config ?? {})) {
      if (typeof value !== "string") continue;
      const path = value.trim();
      if (parseCloudModelPath(path) && !isLocalApiModelPath(path)) found.add(path);
    }
  }
  return [...found];
}

export function formatModelDisplayName(
  modelPath: string,
  providers?: CloudProviderConfig[]
): string {
  const parsed = parseCloudModelPath(modelPath);
  if (parsed) {
    const prov = providers?.find((p) => p.id === parsed.providerId);
    return prov ? `${parsed.modelId} (${prov.name.split(" ")[0]})` : `${parsed.providerId}/${parsed.modelId}`;
  }
  return modelPath.split(/[\\/]/).pop() ?? modelPath;
}

export interface ModelTuningProfile {
  agentParallelism?: number;
  contextSize: number;
  compactAtTokens?: number;
  cacheTypeK: string;
  cacheTypeV: string;
  flashAttn: boolean;
  gpuLayers: number;
  batchSize: number;
  ubatchSize: number;
  threads: number;
  mlock: boolean;
  noMmap: boolean;
  extraArgs: string;
  temperature: number;
  topP: number;
  minP: number;
  repeatPenalty: number;
  maxTokens: number;
  seed: number;
  mmprojPath: string;
  effectiveContextSize?: number;
  autoContextSize?: number;
}

export interface AgentToolCallRecord {
  id: string;
  name: string;
  argsJson: string;
  status: string;
  outputPreview: string;
  durationMs: number;
  exitCode?: number | null;
  filePath?: string | null;
  previousContent?: string | null;
  fileExisted?: boolean;
  diffPreview?: string | null;
  addedLines: number;
  removedLines: number;
  screenshotPath?: string | null;
  cursorX?: number | null;
  cursorY?: number | null;
  undone: boolean;
}

export interface AgentChatMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  thinking: string;
  attachments?: string[];
  toolCalls: AgentToolCallRecord[];
  timestamp: number;
  inferenceMs?: number | null;
  firstTokenMs?: number | null;
  tokensPerSecond?: number | null;
  prefillMs?: number | null;
  generationMs?: number | null;
  promptTokens?: number | null;
  contextCapacity?: number | null;
}

export interface AgentLimits {
  iterations?: number;
  totalInferences?: number;
  verifierSteps?: number;
  reviewAttempts?: number;
  identicalResults?: number;
  recoveryAttempts?: number;
}

export interface AgentSession {
  id: string;
  title: string;
  workspace: string;
  modelPath: string;
  permissionMode: PermissionMode;
  useRag: boolean;
  compactAtTokens?: number;
  agentLimits?: AgentLimits;
  reasoningEffort?: ReasoningEffort;
  enabledSkills: string[];
  pinnedFiles: string[];
  pinned?: boolean;
  allowedSessionTools: string[];
  messages: AgentChatMessage[];
  executionCheckpoint?: unknown;
  revision?: number;
  updatedAt: number;
}

export interface AgentSessionSummary {
  id: string;
  title: string;
  workspace: string;
  updatedAt: number;
  messageCount: number;
  recoveryAvailable?: boolean;
  permissionMode: PermissionMode;
  pinned?: boolean;
}

export interface AgentTodoItem {
  title: string;
  status: "pending" | "in_progress" | "done" | "failed" | string;
}

export interface SavedMcpServer {
  id: string;
  name: string;
  enabled: boolean;
  command: string;
  args: string[];
  env: Record<string, string>;
  allowedTools: string[];
}

export interface AgentArtifactPreview {
  title: string;
  path: string;
  kind: "markdown" | "html" | string;
  content: string;
}

export interface PendingAgentQuestion {
  callId: string;
  requestId: string;
  question: string;
  options: string[];
  allowMultiple: boolean;
}

export type AgentChatEvent = { turn_id?: string | null } & (
  | {
      type: "token";
      session_id: string;
      message_id: string;
      is_thinking: boolean;
      token: string;
    }
  | {
      type: "harness_progress";
      session_id: string;
      task_title?: string | null;
      phase: string;
      inferences: number;
      inference_limit: number;
    }
  | {
      type: "todo_updated";
      session_id: string;
      items: AgentTodoItem[];
    }
  | {
      type: "question_requested";
      session_id: string;
      call_id: string;
      request_id: string;
      question: string;
      options: string[];
      allow_multiple: boolean;
    }
  | {
      type: "artifact_updated";
      session_id: string;
      title: string;
      path: string;
      kind: string;
      content: string;
    }
  | {
      type: "tool_started";
      session_id: string;
      message_id: string;
      call: AgentToolCallRecord;
    }
  | {
      type: "tool_finished";
      session_id: string;
      message_id: string;
      call: AgentToolCallRecord;
    }
  | {
      type: "permission_requested";
      request_id: string;
      session_id: string;
      message_id: string;
      call_id: string;
      tool_name: string;
      summary: string;
      preview: string;
    }
  | {
      type: "context_usage";
      session_id: string;
      model_path: string;
      used_tokens: number;
      max_tokens: number;
      compact_at_tokens: number;
    }
  | {
      type: "turn_finished";
      session_id: string;
      status: string;
      context_used_chars: number;
      context_max_tokens: number;
      summary: string;
    });

export interface BrowserFrameEvent {
  session_id: string;
  url: string;
  title: string;
  action: string;
  target_label: string | null;
  cursor_x: number | null;
  cursor_y: number | null;
  frame_base64: string;
  console_errors: string[];
  network_errors: string[];
}

export interface WorkspaceMemoryFileInfo {
  name: string;
  relPath: string;
  content: string;
  sizeBytes: number;
}

export interface GraphValidationIssue {
  nodeId: string;
  title: string;
  message: string;
  port?: { direction: "input" | "output"; id: string };
  field?:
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

export type RuntimeBackendKind = "auto" | "cuda" | "vulkan" | "rocm" | "metal" | "cpu";

export interface GpuInfo {
  name: string;
  vendor: string;
  vram_mb: number | null;
}

export interface DxgiMemoryBudget {
  name: string;
  local_budget_mb: number | null;
  local_usage_mb: number | null;
  nonlocal_budget_mb: number | null;
  nonlocal_usage_mb: number | null;
}

export interface HardwareProfile {
  os: string;
  arch: string;
  cpu_brand: string;
  cpu_cores: number;
  total_ram_mb: number;
  available_ram_mb?: number | null;
  largest_free_vram_mb?: number | null;
  largest_free_gtt_mb?: number | null;
  metal_recommended_working_set_mb?: number | null;
  dxgi_memory_budgets?: DxgiMemoryBudget[];
  shared_memory_likely?: boolean;
  gpus: GpuInfo[];
  recommended_backend: RuntimeBackendKind;
  available_backends: RuntimeBackendKind[];
}

export interface RuntimeInstallInfo {
  backend: RuntimeBackendKind;
  version: string;
  binary_path: string;
  asset_name: string;
}

export interface RuntimeStatusSnapshot {
  install_dir: string;
  installed: RuntimeInstallInfo[];
  custom_binary_path?: string | null;
}

export interface RuntimeDownloadEvent {
  backend: RuntimeBackendKind;
  stage: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  message: string;
}

export interface ModelLoadProgressEvent {
  stage: "unloading" | "starting" | "loading" | "ready" | "error" | "unloaded" | string;
  model_name: string;
  percent: number | null;
  message: string;
}
