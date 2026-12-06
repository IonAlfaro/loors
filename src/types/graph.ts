import type { Edge, Node } from "@xyflow/react";
import workflowContract from "./workflow-contract.json" with { type: "json" };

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

export interface DispatcherRouteSpec {
  id: string;
  label: string;
  description: string;
}

export const DEFAULT_DISPATCHER_ROUTES: DispatcherRouteSpec[] = [
  { id: "route_a", label: "Ruta A", description: "Primera categoría o departamento" },
  { id: "route_b", label: "Ruta B", description: "Segunda categoría o departamento" },
  { id: "route_c", label: "Ruta C", description: "Tercera categoría o departamento" },
];

export function sanitizeRouteId(raw: string, fallback: string): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "_")
    .replace(/^_+|_+$/g, "");
  return !cleaned || cleaned === "fallback" || cleaned.endsWith("_ref") ? fallback : cleaned;
}

export function getDispatcherRoutes(config: Record<string, unknown>): DispatcherRouteSpec[] {
  const raw = config.routes;
  if (!Array.isArray(raw) || raw.length === 0) {
    return DEFAULT_DISPATCHER_ROUTES;
  }
  const seen = new Set<string>();
  const out: DispatcherRouteSpec[] = [];
  raw.forEach((item, index) => {
    if (!item || typeof item !== "object") return;
    const obj = item as Record<string, unknown>;
    const id = sanitizeRouteId(String(obj.id ?? ""), `route_${index + 1}`);
    if (seen.has(id)) return;
    seen.add(id);
    const label = String(obj.label ?? "").trim() || id;
    const description = String(obj.description ?? "").trim();
    out.push({ id, label, description });
  });
  return out.length > 0 ? out : DEFAULT_DISPATCHER_ROUTES;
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

export interface NodeBlueprint {
  kind: LoorsNodeKind;
  label: string;
  category: "Entrada" | "IA Local" | "Sistema" | "Control" | "Salida";
  accent: string;
  description: string;
  inputs: PortSpec[];
  outputs: PortSpec[];
  defaultConfig: Record<string, unknown>;
}

export const NODE_BLUEPRINTS: Record<LoorsNodeKind, NodeBlueprint> = {
  task_input: {
    kind: "task_input",
    label: "Task Input",
    category: "Entrada",
    accent: "#38bdf8",
    description: "Define la tarea inicial y el workspace del proyecto.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "prompt", label: "prompt", kind: "data" },
    ],
    defaultConfig: {
      workspace: ".",
      prompt: "Fix the failing tests and verify everything builds cleanly.",
    },
  },
  trigger: {
    kind: "trigger",
    label: "Trigger (Webhook / Cron)",
    category: "Entrada",
    accent: "#06b6d4",
    description:
      "Dispara el arnés automáticamente por Cron, intervalo, Webhook HTTP, Bot de Telegram o Email entrante.",
    inputs: [],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "payload", label: "payload", kind: "data" },
    ],
    defaultConfig: {
      triggerType: "webhook",
      webhookPort: 14290,
      webhookToken: "",
      intervalMinutes: 30,
      cronExpr: "0 * * * *",
      botToken: "",
      allowedChatId: "",
      emailMode: "webhook",
      emailWebhookPort: 14291,
      emailAuthToken: "",
      emailPollUrl: "",
      emailPollToken: "",
      emailPollSeconds: 60,
      emailAllowedSenders: "",
      concurrencyPolicy: "",
      maxConcurrent: 2,
      runOnStart: false,
      payloadTemplate: "Evento recibido en Trigger.",
    },
  },
  workspace: {
    kind: "workspace",
    label: "Workspace / Proyecto",
    category: "Sistema",
    accent: "#0ea5e9",
    description:
      "Carpeta de proyecto enchufable: conéctala a Agent/Shell/RAG (workspace) o úsala en línea (exec) para cambiar de proyecto en mitad del flujo.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    defaultConfig: {
      path: "",
      inlineExec: false,
    },
  },
  local_model: {
    kind: "local_model",
    label: "Local Model (GGUF)",
    category: "IA Local",
    accent: "#a855f7",
    description: "Carga un modelo GGUF en el runtime embebido de llama.cpp.",
    inputs: [],
    outputs: [{ id: "model_ref", label: "model", kind: "model" }],
    defaultConfig: {
      modelPath: "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf",
      mmprojPath: "",
      contextSize: 0,
      gpuLayers: -1,
      temperature: 0.2,
      topP: 0.95,
      maxTokens: 0,
      flashAttn: true,
    },
  },
  skill: {
    kind: "skill",
    label: "Skill (SKILL.md)",
    category: "IA Local",
    accent: "#2dd4bf",
    description: "Enchufa una skill (SKILL.md o inline) a un Agent Node (inject u on_demand).",
    inputs: [],
    outputs: [{ id: "skill_ref", label: "skill", kind: "skill" }],
    defaultConfig: {
      mode: "inject",
      skillPath: "",
      description: "Reglas e instrucciones especializadas para el agente",
      inlineInstructions: "",
    },
  },
  mcp_server: {
    kind: "mcp_server",
    label: "MCP Server (stdio)",
    category: "Sistema",
    accent: "#fb923c",
    description: "Conecta un servidor MCP por stdio (Jira, GitHub, Postgres, Playwright...) a un agente.",
    inputs: [],
    outputs: [{ id: "mcp_ref", label: "mcp", kind: "mcp" }],
    defaultConfig: {
      serverName: "filesystem",
      command: "npx",
      args: "-y @modelcontextprotocol/server-filesystem .",
      envJson: "{}",
      allowedTools: "",
    },
  },
  agent: {
    kind: "agent",
    label: "Agent Node",
    category: "IA Local",
    accent: "#818cf8",
    description: "Ejecuta un agente con herramientas de código, skills y MCP conectados.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
      { id: "skill_ref", label: "skills", kind: "skill" },
      { id: "mcp_ref", label: "mcp", kind: "mcp" },
      { id: "knowledge_ref", label: "knowledge", kind: "data" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
      { id: "feedback", label: "retry", kind: "retry" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "response", label: "output", kind: "data" },
    ],
    defaultConfig: {
      systemPrompt:
        "You are an expert software engineer. Use your tools to explore, read, make surgical edits, and verify changes.",
      tools: [
        "list_files",
        "find_files",
        "grep_search",
        "read_file",
        "compare_documents",
        "edit_file",
        "write_file",
        "create_excel",
        "create_csv",
        "create_word",
        "create_pdf",
        "run_cmd",
        "git_diff",
      ],
      maxSteps: 0,
    },
  },
  shell: {
    kind: "shell",
    label: "Shell / Test",
    category: "Sistema",
    accent: "#f59e0b",
    description: "Ejecuta un comando de terminal (tests, build, lint) y captura stdout/stderr.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "stderr", label: "stderr", kind: "data" },
    ],
    defaultConfig: {
      command: "cargo test",
      timeoutSec: 120,
    },
  },
  condition: {
    kind: "condition",
    label: "Condition",
    category: "Control",
    accent: "#ec4899",
    description: "Evalúa una condición y bifurca el flujo en true o false.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "true", label: "true", kind: "true" },
      { id: "false", label: "false", kind: "false" },
    ],
    defaultConfig: {
      expression: "exit_code == 0",
    },
  },
  loop_guard: {
    kind: "loop_guard",
    label: "Loop Guard",
    category: "Control",
    accent: "#22c55e",
    description: "Controla el límite de iteraciones e inyecta feedback de vuelta al agente.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "feedback", label: "error", kind: "data" },
    ],
    outputs: [
      { id: "retry", label: "retry", kind: "retry" },
      { id: "exhausted", label: "max_hit", kind: "false" },
      { id: "stalled", label: "stalled", kind: "false" },
    ],
    defaultConfig: {
      maxIterations: 5,
      stagnationWindow: 0,
      minImprovement: 0,
      feedbackTemplate: "Los tests fallaron. Corrige el código usando este error:\n{{stderr}}",
    },
  },
  git_checkpoint: {
    kind: "git_checkpoint",
    label: "Git Checkpoint",
    category: "Sistema",
    accent: "#fb923c",
    description: "Captura git diff ({{git_diff}}), crea un snapshot o hace rollback seguro.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      mode: "diff",
    },
  },
  knowledge_rag: {
    kind: "knowledge_rag",
    label: "Knowledge / RAG",
    category: "IA Local",
    accent: "#06b6d4",
    description:
      "Índice RAG híbrido (BM25 + Embeddings semánticos) sobre código, PDFs y documentos Office con citas de página/cláusula.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "knowledge_ref", label: "knowledge", kind: "data" },
    ],
    defaultConfig: {
      mode: "hybrid",
      subpath: "",
      queryTemplate: "{{current_prompt}}",
      topK: 5,
      maxChars: 6000,
      embeddingModel: "",
      workspace: "",
      inlineExec: false,
    },
  },
  context_compactor: {
    kind: "context_compactor",
    label: "Context Compactor",
    category: "Control",
    accent: "#06b6d4",
    description: "Compacta y formatea el contexto entre iteraciones para evitar saturación.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      maxChars: 4000,
      template:
        "Objetivo: {{prompt}}\nIteración: {{iteration}}\nÚltimo error:\n{{stderr}}\nDiff actual:\n{{git_diff}}",
    },
  },
  human_gate: {
    kind: "human_gate",
    label: "Human Gate",
    category: "Control",
    accent: "#eab308",
    description: "Pausa el arnés para revisar el git diff y aprobar o devolver feedback.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "approved", label: "approved", kind: "true" },
      { id: "rejected", label: "feedback", kind: "retry" },
    ],
    defaultConfig: {
      message: "Revisa el diff generado. ¿Aprobamos los cambios o pedimos ajustes?",
    },
  },
  memory_file: {
    kind: "memory_file",
    label: "Memory / State File",
    category: "Sistema",
    accent: "#60a5fa",
    description: "Lee, sobrescribe o añade entradas a BACKLOG.md / DECISIONS.md ({{memory}}).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      mode: "read",
      filePath: ".loors/BACKLOG.md",
      template:
        "## Iteración {{iteration}}\n- Resultado: {{agent_output}}\n- Evaluación: {{judge_reason}}\n",
    },
  },
  llm_judge: {
    kind: "llm_judge",
    label: "LLM Judge / Router",
    category: "IA Local",
    accent: "#f43f5e",
    description: "Evalúa calidad/mejora con IA local y decide pass (keep) o fail (revert/retry).",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [
      { id: "pass", label: "pass", kind: "true" },
      { id: "fail", label: "fail", kind: "false" },
    ],
    defaultConfig: {
      rubric:
        "Evalúa si los cambios cumplen el objetivo, pasan los tests y mejoran el proyecto sin regresiones.",
      inputTemplate:
        "Objetivo: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemoria:\n{{memory}}",
    },
  },
  llm_dispatcher: {
    kind: "llm_dispatcher",
    label: "LLM Dispatcher",
    category: "IA Local",
    accent: "#f59e0b",
    description: "Clasifica el contexto con IA y enruta dinámicamente el flujo hacia una de múltiples salidas.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [{ id: "fallback", label: "Fallback", kind: "false" }],
    defaultConfig: {
      instructions:
        "Analiza la entrada y elige exactamente una ruta según la descripción de cada departamento o categoría.",
      inputTemplate: "{{current_prompt}}",
      reasoningEffort: "low",
      routes: DEFAULT_DISPATCHER_ROUTES,
    },
  },
  email: {
    kind: "email",
    label: "Email (IMAP / SMTP / Draft)",
    category: "Sistema",
    accent: "#38bdf8",
    description:
      "Lee correos y adjuntos por IMAP, envía emails por SMTP o guarda borradores en Drafts / .eml.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      action: "send",
      imapHost: "",
      imapPort: 993,
      imapTls: true,
      imapUser: "",
      imapPassword: "",
      mailbox: "INBOX",
      searchQuery: "UNSEEN",
      maxMessages: 10,
      markSeen: false,
      smtpHost: "",
      smtpPort: 587,
      smtpTlsMode: "starttls",
      smtpUser: "",
      smtpPassword: "",
      from: "",
      to: "",
      cc: "",
      subject: "",
      bodyTemplate: "{{agent_output}}",
      html: false,
      inReplyTo: "",
      attachmentsTemplate: "",
      draftsMailbox: "Drafts",
      emlPath: ".loors/drafts/draft-{{run_id}}.eml",
    },
  },
  http_request: {
    kind: "http_request",
    label: "HTTP / API (Jira, etc.)",
    category: "Sistema",
    accent: "#2dd4bf",
    description: "Conecta el arnés con Jira, GitHub, webhooks o APIs REST ({{http_response}}).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      method: "GET",
      url: "https://tu-empresa.atlassian.net/rest/api/3/issue/PROJ-123",
      headersJson: "{\n  \"Authorization\": \"Basic ${JIRA_AUTH_B64}\",\n  \"Accept\": \"application/json\"\n}",
      bodyTemplate: "",
    },
  },
  database: {
    kind: "database",
    label: "Base de datos (SQL)",
    category: "Sistema",
    accent: "#a78bfa",
    description: "Consulta o escribe en SQLite, PostgreSQL, MySQL, SQL Server u Oracle con parámetros seguros ({{db_result}}).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      engine: "sqlite",
      path: ".loors/db/loors.sqlite",
      connectionUrl: "",
      mode: "read",
      createIfMissing: false,
      schemaSql: "",
      query: "SELECT * FROM tabla WHERE columna = ?",
      paramsTemplate: "[\"{{agent_output}}\"]",
      maxRows: 200,
      timeoutSeconds: 30,
    },
  },
  parallel_fanout: {
    kind: "parallel_fanout",
    label: "Parallel Fan-Out (Worktrees)",
    category: "Control",
    accent: "#38bdf8",
    description: "Ejecuta Rama A y Rama B en paralelo en git worktrees aislados (Best-of-N) y fusiona resultados.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "branch_a", label: "branch_a", kind: "data" },
      { id: "branch_b", label: "branch_b", kind: "data" },
      { id: "merged", label: "merged", kind: "true" },
    ],
    defaultConfig: {
      useWorktrees: true,
    },
  },
  swarm: {
    kind: "swarm",
    label: "Agent Swarm",
    category: "IA Local",
    accent: "#ec4899",
    description:
      "Enjambre sincronizado de agentes especialistas con pizarra compartida (@menciones), concurrencia segura y worktrees opcionales.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
      { id: "skill_ref", label: "skill", kind: "skill" },
      { id: "mcp_ref", label: "mcp", kind: "mcp" },
      { id: "knowledge_ref", label: "rag", kind: "data" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
      { id: "feedback", label: "feedback", kind: "retry" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      planningMode: "auto",
      objectiveTemplate: "{{current_prompt}}",
      coordinatorPrompt:
        "Analyze the objective and hardware budget, decide how many specialist workers or batch subtasks are needed, spawn them with swarm_spawn_worker or swarm_spawn_batch, review their deliverables, and call swarm_finish with a complete synthesized report.",
      maxRounds: 8,
      maxConcurrency: 0,
      useWorktrees: false,
      workers: [],
    },
  },
  subgraph: {
    kind: "subgraph",
    label: "Sub-arnés (Subgraph)",
    category: "Control",
    accent: "#c084fc",
    description: "Ejecuta otro flujo .loors.json completo como un único bloque reutilizable.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      workflowPath: "",
      inputTemplate: "{{current_prompt}}",
    },
  },
  custom: {
    kind: "custom",
    label: "Custom Node",
    category: "Sistema",
    accent: "#f472b6",
    description: "Nodo personalizado definido por el usuario (CLI, Prompt o HTTP).",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      runner: "shell",
      commandTemplate: "echo Hola desde mi nodo custom",
      branchOnExit: true,
      accent: "#f472b6",
      customFields: [],
    },
  },
  notify: {
    kind: "notify",
    label: "Notify (Telegram / Discord)",
    category: "Salida",
    accent: "#38bdf8",
    description:
      "Envía resultados o alertas por Telegram Bot, Discord Webhook o Webhook HTTP.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      channel: "telegram",
      botToken: "",
      chatId: "",
      webhookUrl: "",
      messageTemplate: "{{agent_output}}",
    },
  },
  for_each: {
    kind: "for_each",
    label: "For Each / Iterator",
    category: "Control",
    accent: "#a78bfa",
    description: "Itera sobre un array JSON o líneas de texto, emitiendo {{item}} por 'each' y cerrando por 'done'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "each", label: "each", kind: "retry" },
      { id: "done", label: "done", kind: "true" },
    ],
    defaultConfig: {
      itemsSource: "{{agent_output}}",
      splitMode: "auto",
      maxItems: 0,
    },
  },
  create_excel: {
    kind: "create_excel",
    label: "Crear Excel",
    category: "Salida",
    accent: "#22c55e",
    description: "Convierte una lista de objetos JSON en un archivo .xlsx.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "datos.xlsx", sourceTemplate: "{{agent_output}}", columnKeys: "" },
  },
  create_csv: {
    kind: "create_csv",
    label: "Crear CSV",
    category: "Salida",
    accent: "#14b8a6",
    description: "Convierte una lista de objetos JSON en un archivo CSV separado por comas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "datos.csv", sourceTemplate: "{{agent_output}}", columnKeys: "" },
  },
  create_word: {
    kind: "create_word",
    label: "Crear Word",
    category: "Salida",
    accent: "#60a5fa",
    description: "Genera un informe .docx editable con título, secciones y tablas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "informe.docx", sourceTemplate: "{{agent_output}}" },
  },
  create_pdf: {
    kind: "create_pdf",
    label: "Crear PDF",
    category: "Salida",
    accent: "#fb7185",
    description: "Genera un informe PDF con título, secciones y tablas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "informe.pdf", sourceTemplate: "{{agent_output}}" },
  },
  read_document: {
    kind: "read_document",
    label: "Leer documento",
    category: "Entrada",
    accent: "#a78bfa",
    description:
      "Extrae texto y tablas de .pdf (con páginas y OCR automático), .docx, .odt, .xlsx, .pptx, .epub, .csv e imágenes.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "", startPage: 0, endPage: 0 },
  },
  compare_documents: {
    kind: "compare_documents",
    label: "Comparar documentos",
    category: "Entrada",
    accent: "#f472b6",
    description:
      "Compara dos documentos (.pdf, .docx, .odt, .xlsx, .txt) y genera el diff estructurado (redline) por cláusulas y páginas.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { pathA: "", pathB: "", contextLines: 3 },
  },
  data_transform: {
    kind: "data_transform",
    label: "Transformar datos",
    category: "Control",
    accent: "#38bdf8",
    description: "Extrae un valor JSON y selecciona o renombra campos de un objeto o de cada elemento de una lista.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      sourceTemplate: "{{agent_output}}",
      rootPointer: "",
      fields: [],
    },
  },
  json_validator: {
    kind: "json_validator",
    label: "JSON Validator",
    category: "Control",
    accent: "#10b981",
    description: "Extrae y valida JSON estricto + claves obligatorias; enruta a 'valid' o 'invalid'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "valid", label: "valid", kind: "true" },
      { id: "invalid", label: "invalid", kind: "false" },
    ],
    defaultConfig: {
      sourceTemplate: "{{agent_output}}",
      expectType: "object",
      requiredKeys: "",
    },
  },
  verifier: {
    kind: "verifier",
    label: "Verifier",
    category: "Control",
    accent: "#f59e0b",
    description: "Comprueba el trabajo del agente de forma independiente: ejecuta un comando, repite el cálculo o confirma citas, y detecta trampas (tests editados, patrones prohibidos). Sale por 'pass', 'fail' o 'cheat'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "pass", label: "pass", kind: "true" },
      { id: "fail", label: "fail", kind: "false" },
      { id: "cheat", label: "cheat", kind: "false" },
    ],
    defaultConfig: {
      runner: "command",
      phase: "check",
      command: "",
      protectedPaths: "",
      forbiddenPatterns: "",
    },
  },
  research_state: {
    kind: "research_state",
    label: "Research Notes",
    category: "Control",
    accent: "#a78bfa",
    description: "Guarda o lee el cuaderno de investigación del run (hipótesis, evidencia, callejones sin salida, preguntas), compartido por todos los nodos y ramas paralelas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      op: "record",
      kind: "claim",
      key: "",
      text: "{{agent_output}}",
    },
  },
  knowledge_ingest: {
    kind: "knowledge_ingest",
    label: "Knowledge Ingest",
    category: "Control",
    accent: "#34d399",
    description: "Descarga páginas web (o toma ficheros del proyecto), las guarda como texto con su origen y fecha, las anota como fuentes del cuaderno de investigación y reindexa el conocimiento.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      sources: "",
      folder: ".loors/sources",
      index: true,
      allowPrivateNetwork: false,
    },
  },
  kernel: {
    kind: "kernel",
    label: "Python Kernel",
    category: "Control",
    accent: "#f59e0b",
    description: "Ejecuta Python en una sesión que conserva sus variables entre pasos (cálculos largos, datos, simulaciones). En Docker sin red, o en esta máquina si lo permites.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      session: "default",
      code: "",
      dockerImage: "python:3.12-slim",
      allowHost: false,
      network: false,
      timeoutSec: 120,
      reset: false,
    },
  },
  parallel_map: {
    kind: "parallel_map",
    label: "Parallel Map",
    category: "Control",
    accent: "#38bdf8",
    description: "Lanza N intentos en paralelo de los pasos conectados a 'each' (cada uno con su variante y su presupuesto) y recoge los resultados para un nodo Select.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "each", label: "each", kind: "retry" },
      { id: "merged", label: "merged", kind: "true" },
    ],
    defaultConfig: {
      count: 3,
      variants: "",
      maxConcurrency: 2,
      useWorktrees: false,
      branchMaxLlmCalls: 0,
      branchMaxSeconds: 0,
      resultTemplate: "{{agent_output}}",
    },
  },
  select: {
    kind: "select",
    label: "Select",
    category: "Control",
    accent: "#facc15",
    description: "Elige entre los intentos de un Parallel Map: el mejor puntuado, el primero que pasa, o los junta. Nunca elige un intento con trampa.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "none", label: "none", kind: "false" },
    ],
    defaultConfig: {
      strategy: "best_score",
      requirePass: true,
      dedupe: true,
    },
  },
  output: {
    kind: "output",
    label: "Output / End",
    category: "Salida",
    accent: "#14b8a6",
    description: "Finaliza el flujo y resume iteraciones y cambios aplicados.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [],
    defaultConfig: {
      label: "Completed",
    },
  },
};

// Keep editor handles sourced from the same versioned catalog the import path
// and Rust executor validate. Labels and visual kinds stay local to Studio.
for (const kind of Object.keys(workflowContract.nodes) as LoorsNodeKind[]) {
  const contract = workflowContract.nodes[kind];
  const blueprint = NODE_BLUEPRINTS[kind];
  const existingPorts = new Map([...blueprint.inputs, ...blueprint.outputs].map((port) => [port.id, port]));
  const toPort = (id: string): PortSpec => existingPorts.get(id) ?? {
    id,
    label: id,
    kind: id === "exec" ? "exec"
      : id === "model_ref" ? "model"
      : id === "skill_ref" ? "skill"
      : id === "mcp_ref" ? "mcp"
      : id === "true" || id === "pass" || id === "approved" || id.startsWith("branch_") ? "true"
      : id === "false" || id === "fail" || id === "rejected" || id === "error" || id === "fallback" ? "false"
      : id === "retry" || id === "feedback" || id === "exhausted" ? "retry"
      : "data",
  };
  blueprint.inputs = contract.inputs.map(toPort);
  blueprint.outputs = contract.outputs.map(toPort);
}

export function validateGraphBeforeRun(
  nodes: LoorsFlowNode[],
  edges: LoorsFlowEdge[],
  locale: "en" | "es" = "en",
): GraphValidationIssue[] {
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const issues: GraphValidationIssue[] = [];
  const taskInput = nodes.find((n) => n.data.kind === "task_input");
  const triggerNode = nodes.find((n) => n.data.kind === "trigger");
  if (!taskInput && !triggerNode) {
    issues.push({
      nodeId: nodes[0]?.id ?? "",
      title: L("Flow", "Flujo"),
      message: L("Add an input node (Task Input or Trigger).", "Falta un nodo de entrada (Task Input o Trigger)."),
    });
  }
  if (triggerNode) {
    const hasOut = edges.some((e) => e.source === triggerNode.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: triggerNode.id,
        title: triggerNode.data.title,
        message: L("Connect the Trigger's 'exec' output to the next step.", "Conecta la salida 'exec' del Trigger al siguiente paso."),
        port: { direction: "output", id: "exec" },
      });
    }
    const tType = String(triggerNode.data.config.triggerType ?? "webhook");
    const isTokenValidOrEnv = (raw: string) =>
      /\$\{[A-Za-z_][A-Za-z0-9_]*\}/.test(raw) || raw.length >= 32;
    if (tType === "webhook") {
      const tok = String(triggerNode.data.config.webhookToken ?? "").trim();
      if (!tok || !isTokenValidOrEnv(tok)) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter a webhook Bearer token (min 32 chars) or ${LOORS_WEBHOOK_TOKEN}.",
            "Introduce un token Bearer para el Webhook (mín. 32 caracteres) o ${LOORS_WEBHOOK_TOKEN}."
          ),
          field: "webhookToken",
        });
      }
    } else if (tType === "cron") {
      const expr = String(triggerNode.data.config.cronExpr ?? "").trim();
      const validShorthand = ["@hourly", "@daily", "@midnight", "@weekly", "@monthly"].includes(
        expr.toLowerCase()
      );
      const validFields = expr.split(/\s+/).filter(Boolean).length === 5;
      if (!expr || (!validShorthand && !validFields)) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter a valid 5-field UTC cron expression (e.g. 0 * * * *) or @hourly / @daily.",
            "Introduce una expresión cron UTC de 5 campos (ej. 0 * * * *) o @hourly / @daily."
          ),
          field: "cronExpr",
        });
      }
    } else if (tType === "slack") {
      if (!String(triggerNode.data.config.slackAppToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter the Slack app-level token (xapp-…) or ${SLACK_APP_TOKEN}.",
            "Introduce el token de aplicación de Slack (xapp-…) o ${SLACK_APP_TOKEN}."
          ),
          field: "slackAppToken",
        });
      }
      if (!String(triggerNode.data.config.slackAllowedChannels ?? "").trim() && !String(triggerNode.data.config.slackAllowedUsers ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter at least one allowed Slack channel or user ID.",
            "Introduce al menos un canal o usuario de Slack permitido."
          ),
          field: "slackAllowedChannels",
        });
      }
    } else if (tType === "telegram") {
      if (!String(triggerNode.data.config.botToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter the Telegram bot token (@BotFather) or ${TELEGRAM_BOT_TOKEN}.",
            "Introduce el Bot Token de Telegram (@BotFather) o ${TELEGRAM_BOT_TOKEN}."
          ),
          field: "botToken",
        });
      }
      if (!String(triggerNode.data.config.allowedChatId ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter at least one allowed Telegram Chat ID (or ${TELEGRAM_CHAT_ID}).",
            "Introduce al menos un Chat ID permitido de Telegram (o ${TELEGRAM_CHAT_ID})."
          ),
          field: "allowedChatId",
        });
      }
    } else if (tType === "email") {
      const mode = String(triggerNode.data.config.emailMode ?? "webhook");
      if (mode === "imap") {
        if (!String(triggerNode.data.config.imapHost ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP server host (e.g. imap.gmail.com).", "Introduce el servidor IMAP (ej. imap.gmail.com)."),
            field: "imapHost",
          });
        }
        if (!String(triggerNode.data.config.imapUser ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP username / email address.", "Introduce el usuario o email de la cuenta IMAP."),
            field: "imapUser",
          });
        }
        if (!String(triggerNode.data.config.imapPassword ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP password or ${ENV_VAR}.", "Introduce la contraseña IMAP o ${ENV_VAR}."),
            field: "imapPassword",
          });
        }
      } else if (mode === "poll_api") {
        if (!String(triggerNode.data.config.emailPollUrl ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L(
              "Enter the HTTPS mailbox JSON API URL to poll for incoming emails.",
              "Introduce la URL HTTPS de la API JSON del buzón para consultar correos."
            ),
            field: "emailPollUrl",
          });
        }
      } else {
        const tok = String(triggerNode.data.config.emailAuthToken ?? "").trim();
        if (!tok || !isTokenValidOrEnv(tok)) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L(
              "Enter an email webhook Bearer token (min 32 chars) or ${LOORS_EMAIL_TOKEN}.",
              "Introduce un token Bearer para el webhook de Email (mín. 32 caracteres) o ${LOORS_EMAIL_TOKEN}."
            ),
            field: "emailAuthToken",
          });
        }
      }
    }
  }
  if (taskInput) {
    const ws = String(taskInput.data.config.workspace ?? "").trim();
    if (!ws || ws === ".") {
      issues.push({
        nodeId: taskInput.id,
        title: taskInput.data.title,
        message: L("Choose a valid project folder (Workspace).", "Elige una carpeta de proyecto (Workspace) válida."),
        field: "workspace",
      });
    }
    const hasOut = edges.some((e) => e.source === taskInput.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: taskInput.id,
        title: taskInput.data.title,
        message: L("Connect Task Input's 'exec' output to the first step.", "Conecta la salida 'exec' de Task Input al primer paso."),
        port: { direction: "output", id: "exec" },
      });
    }
  }

  for (const n of nodes) {
    if (n.data.kind === "local_model") {
      const mp = String(n.data.config.modelPath ?? "").trim();
      if (!mp || mp === "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf") {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Select a local GGUF model or a cloud/API model in this node.", "Selecciona un modelo GGUF local o un modelo Cloud/API en este nodo."),
          field: "modelPath",
        });
      }
    }
    if (n.data.kind === "agent" || n.data.kind === "llm_judge" || n.data.kind === "llm_dispatcher") {
      const hasModel = edges.some(
        (e) => e.target === n.id && e.targetHandle === "model_ref"
      );
      if (!hasModel) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Connect a Model node to the 'model' port.", "Falta conectar un nodo Local Model al puerto 'model'."),
          port: { direction: "input", id: "model_ref" },
        });
      }
    }
    if (n.data.kind === "email") {
      const act = String(n.data.config.action ?? "send");
      if (act === "fetch" || (act === "draft" && String(n.data.config.imapHost ?? "").trim())) {
        for (const field of ["imapUser", "imapPassword"] as const) {
          if (!String(n.data.config[field] ?? "").trim()) {
            issues.push({ nodeId: n.id, title: n.data.title, field, message: field === "imapUser"
              ? L("Enter the IMAP username.", "Introduce el usuario IMAP.")
              : L("Enter the IMAP password or ${ENV_VAR}.", "Introduce la contraseña IMAP o ${ENV_VAR}.") });
          }
        }
        if (!String(n.data.config.imapHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the IMAP server host.", "Introduce el servidor IMAP."),
            field: "imapHost",
          });
        }
      } else if (act === "send") {
        if (!String(n.data.config.smtpHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the SMTP server host.", "Introduce el servidor SMTP."),
            field: "smtpHost",
          });
        }
        if (!String(n.data.config.to ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter at least one recipient in 'To'.", "Introduce al menos un destinatario en 'Para (To)'."),
            field: "emailTo",
          });
        }
      } else if (act === "draft") {
        if (!String(n.data.config.imapHost ?? "").trim() && !String(n.data.config.emlPath ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Configure an IMAP host (Drafts) or a workspace .eml path.", "Configura un servidor IMAP (Drafts) o una ruta .eml en el workspace."),
            field: "imapHost",
          });
        }
      }
    }
    if (n.data.kind === "verifier") {
      const phase = String(n.data.config.phase ?? "check");
      const runner = String(n.data.config.runner ?? "command");
      if (phase !== "baseline" && (runner === "command" || runner === "rerun") && !String(n.data.config.command ?? "").trim()) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Enter the command that checks the result (tests, or a script that prints SCORE: n).", "Introduce el comando que comprueba el resultado (tests, o un script que imprima SCORE: n)."),
          field: "command",
        });
      }
    }
    if (n.data.kind === "loop_guard") {
      const hasRetry = edges.some(
        (e) => e.source === n.id && e.sourceHandle === "retry"
      );
      if (!hasRetry) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Connect the Loop Guard's 'retry' port back to an earlier step to close the loop.", "Conecta el puerto 'retry' del Loop Guard hacia atrás para cerrar el bucle."),
          port: { direction: "output", id: "retry" },
        });
      }
    }
  }
  return issues;
}


export interface ParsedGgufMeta {
  filename: string;
  baseName: string;
  family: string;
  params: string | null;
  quant: string;
  quantQuality: string;
  quantColor: "q-balanced" | "q-high" | "q-max" | "q-compact" | "q-vision" | "q-default";
  recommended: boolean;
  isMmproj: boolean;
  sourceLabel: string;
  sizeGb: number;
}

export function parseGgufMetadata(
  filenameOrPath: string,
  sizeBytes?: number,
  architecture?: string | null,
  isProjector?: boolean
): ParsedGgufMeta {
  const norm = filenameOrPath.replace(/\\/g, "/");
  const lowerPath = norm.toLowerCase();
  const filename = norm.split("/").pop() || norm;

  const sourceLabel =
    lowerPath.includes(".lmstudio") || lowerPath.includes("lm-studio")
      ? "LM Studio"
      : lowerPath.includes("/loors/") || lowerPath.includes("\\loors\\")
        ? "Loors"
        : norm.includes("/")
          ? "Local"
          : "Hugging Face";

  let stem = filename.replace(/\.gguf$/i, "");
  stem = stem.replace(/-\d{5}-of-\d{5}$/i, "");

  const isMmproj = isProjector ?? (architecture != null ? architecture === "clip" : /mmproj/i.test(stem));

  const quantRegex =
    /(?:^|[-._])((?:UD-)?(?:IQ[1-4]_[A-Z0-9_]+|Q[2-8](?:_[A-Z0-9]+)*|BF16|F16|FP16|F32|MXFP4(?:_MOE)?))$/i;
  let quant = isMmproj ? "MMPROJ" : "GGUF";
  const i1Match = stem.match(/\.(i1[-_](?:IQ|Q)[0-9A-Z_]+)$/i);
  if (i1Match) {
    quant = i1Match[1].toUpperCase();
    stem = stem.slice(0, i1Match.index);
  } else {
    const qm = stem.match(quantRegex);
    if (qm) {
      quant = qm[1].toUpperCase();
      stem = stem.slice(0, stem.length - qm[0].length);
    }
  }

  stem = stem.replace(/^[^_]+_gguf_/i, "");
  const orgPrefixMatch = stem.match(/^([a-z0-9-]+)_([A-Za-z].*)/);
  const cleanStem =
    orgPrefixMatch && !/^[0-9]/.test(orgPrefixMatch[1])
      ? orgPrefixMatch[2]
      : stem;

  const baseName = cleanStem.replace(/[-_.]+$/g, "") || filename;

  const lowName = baseName.toLowerCase();
  let family = "GGUF";
  if (isMmproj) family = "Vision / mmproj";
  else if (lowName.includes("qwen")) family = "Qwen";
  else if (lowName.includes("gemma")) family = "Gemma";
  else if (lowName.includes("deepseek")) family = "DeepSeek";
  else if (lowName.includes("llama") || lowName.includes("codellama")) family = "Llama";
  else if (lowName.includes("mistral") || lowName.includes("devstral") || lowName.includes("codestral")) family = "Mistral";
  else if (lowName.includes("phi")) family = "Phi";
  else if (lowName.includes("gpt-oss") || lowName.includes("glm")) family = lowName.includes("glm") ? "GLM" : "GPT-OSS";

  const paramsMatch = baseName.match(/(?:^|[-_.\s])(\d+(?:\.\d+)?[BM](?:-[A-Z]\d+B)?)(?:$|[-_.\s])/i);
  const params = paramsMatch ? paramsMatch[1].toUpperCase() : null;

  let quantQuality = "GGUF Quantization";
  let quantColor: ParsedGgufMeta["quantColor"] = "q-default";
  let recommended = false;

  const qUp = quant.toUpperCase();
  if (isMmproj) {
    quantQuality = "Vision Projector (VLM)";
    quantColor = "q-vision";
  } else if (
    qUp.includes("Q4_K_M") ||
    qUp.includes("Q4_K_XL") ||
    qUp.includes("IQ4_NL") ||
    qUp.includes("Q4_K_L")
  ) {
    quantQuality = "Balanced";
    quantColor = "q-balanced";
    recommended = true;
  } else if (qUp.includes("Q5") || qUp.includes("Q6")) {
    quantQuality = "High precision";
    quantColor = "q-high";
  } else if (qUp.includes("Q8") || qUp.includes("F16") || qUp.includes("BF16") || qUp.includes("F32")) {
    quantQuality = "Max fidelity";
    quantColor = "q-max";
  } else if (
    qUp.includes("Q2") ||
    qUp.includes("Q3") ||
    qUp.includes("IQ2") ||
    qUp.includes("IQ3") ||
    qUp.includes("Q4_0") ||
    qUp.includes("Q4_K_S") ||
    qUp.includes("IQ4_XS")
  ) {
    quantQuality = "Compact · Low VRAM";
    quantColor = "q-compact";
  }

  return {
    filename,
    baseName,
    family,
    params,
    quant,
    quantQuality,
    quantColor,
    recommended,
    isMmproj,
    sourceLabel,
    sizeGb: sizeBytes ? sizeBytes / (1024 * 1024 * 1024) : 0,
  };
}


export interface ModelModalityCaps {
  text: boolean;
  vision: boolean;
  thinking: boolean;
  tools: boolean;
}

export function detectModelModalities(
  nameOrPath: string,
  hasMmproj = false
): ModelModalityCaps {
  const n = (nameOrPath.split(/[\\/]/).pop() ?? nameOrPath).toLowerCase();
  const isMmproj = n.includes("mmproj");
  const vision =
    hasMmproj ||
    isMmproj ||
    /(?:^|[-_.\s])(vl|vlm|vision|llava|pixtral|internvl|minicpm-v|paligemma|molmo|qwen2\.?5-vl|qwen3-vl|qwen3\.?[5-9]|gemma-?[34]|inkling|gpt-4o|gpt-5|claude-3|claude-4|gemini-[23])/.test(
      n
    );
  const thinking = detectModelReasoningCaps(nameOrPath).supported || /inkling|gemma-?4|glm-?4\.[56]/.test(n);
  const tools = !isMmproj;
  return {
    text: !isMmproj,
    vision,
    thinking: !isMmproj && thinking,
    tools,
  };
}

export interface ModelReasoningCaps {
  supported: boolean;
  allowOff: boolean;
  hint: string;
}

export function detectModelReasoningCaps(modelPath: string, locale: "en" | "es" = "es"): ModelReasoningCaps {
  const name = (modelPath.split(/[\\/]/).pop() ?? modelPath).toLowerCase();
  if (!name.trim()) {
    return { supported: false, allowOff: false, hint: "" };
  }
  if (name.includes("gpt-oss") || /(^|[:/])o[134](-|$)/.test(name)) {
    return {
      supported: true,
      allowOff: false,
      hint: locale === "es" ? "Niveles nativos bajo, medio y alto" : "Native low, medium, and high levels",
    };
  }
  if (
    /claude-(3-7|sonnet-4|opus-4|4|[a-z]+-?[5-9])|gpt-?5|grok-?[34]|gemini-(2\.5|[3-9])|qwen[._ -]?[34]|qwq|deepseek[._ -]?(r1|v3\.1|v3\.2)|r1[._ -]?distill|glm[._ -]?(4\.[5-9]|z1|5)|thinking|reasoner|magistral|cogito|nemotron|seed-oss|kimi-k2|minimax-m1|phi-4-reasoning/.test(
      name
    )
  ) {
    return {
      supported: true,
      allowOff: true,
      hint: locale === "es" ? "Razonamiento con presupuesto de tokens" : "Reasoning with a token budget",
    };
  }
  return {
    supported: false,
    allowOff: false,
    hint: locale === "es" ? "Razonamiento no detectado para este modelo" : "Reasoning support not detected for this model",
  };
}
