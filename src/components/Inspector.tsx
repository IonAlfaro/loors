import { isLocalProjector } from "../types/graph";
import { useReactFlow } from "@xyflow/react";
﻿import { useEffect, useState, type CSSProperties } from "react";
import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  Check,
  ChevronRight,
  ShieldAlert,
  Copy,
  Database,
  GitBranch,
  MoreHorizontal,
  FolderOpen,
  FolderSearch,
  Play,
  PlugZap,
  Plus,
  Settings,
  Sparkles,
  Star,
  Trash2,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import { getHarnessReadiness } from "../lib/harnessReadiness";
import {
  getDispatcherRoutes,
  isResourceKind,
  NODE_BLUEPRINTS,
  sanitizeRouteId,
  validateGraphBeforeRun,
  type DispatcherRouteSpec,
  type GraphValidationIssue,
  type LoorsFlowNode,
  type PortSpec,
  type CustomFieldDef,
  type CustomNodeDef,
  type CloudProviderConfig,
  type LocalModelFile,
  type McpToolInfo,
  type RuntimeStatusSnapshot,
  type SkillSummary,
} from "../types/graph";
import { useGraphStore } from "../store/useGraphStore";
import { getNodeDescription, getNodeGuide, getNodeLabel, useI18n } from "../i18n";

import { NodeIcon } from "./nodes/LoorsNode";
import { getPortLabel, getVisibleNodePorts, PORT_COLORS } from "./nodePorts";

const TEMPLATE_VARS = [
  "{{prompt}}",
  "{{rag_context}}",
  "{{stderr}}",
  "{{stdout}}",
  "{{git_diff}}",
  "{{memory}}",
  "{{loop_ledger}}",
  "{{agent_output}}",
  "{{judge_reason}}",
  "{{dispatch_route}}",
  "{{dispatch_reason}}",
  "{{email_from}}",
  "{{email_subject}}",
  "{{email_attachments}}",
  "{{item}}",
  "{{item_index}}",
  "{{iteration}}",
];

function VarInserter({
  onInsert,
}: {
  onInsert: (token: string) => void;
}) {
  const { locale } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const selectedNodeId = useGraphStore((s) => s.selectedNodeId);
  const upstreamSteps = nodes.filter(
    (n) =>
      n.id !== selectedNodeId &&
      !isResourceKind(n.data.kind) &&
      n.data.kind !== "task_input" &&
      n.data.kind !== "output"
  );

  return (
    <div className="var-bar">
      {TEMPLATE_VARS.map((v) => (
        <button
          key={v}
          type="button"
          className="var-chip"
          title={locale === "es" ? `Insertar ${v}` : `Insert ${v}`}
          onClick={() => onInsert(v)}
        >
          +{v.replace(/[{}]/g, "")}
        </button>
      ))}
      {upstreamSteps.slice(0, 6).map((n) => {
        const cleanTitle = n.data.title.replace(/\s*\([^)]*\)\s*/g, "").trim();
        const shortLabel =
          cleanTitle.length > 18 ? `${cleanTitle.slice(0, 17).trimEnd()}…` : cleanTitle;
        return (
          <button
            key={n.id}
            type="button"
            className="var-chip var-chip-node"
            title={
              locale === "es"
                ? `Insertar salida de "${n.data.title}" ({{node:${n.id}}})`
                : `Insert output from "${n.data.title}" ({{node:${n.id}}})`
            }
            onClick={() => onInsert(`{{node:${n.id}}}`)}
          >
            +node:{shortLabel}
          </button>
        );
      })}
    </div>
  );
}

const TOOL_GROUPS: { titleEn: string; titleEs: string; tools: { id: string; label: string }[] }[] = [
  {
    titleEn: "Code & Files",
    titleEs: "Código y Archivos",
    tools: [
      { id: "read_file", label: "read_file" },
      { id: "compare_documents", label: "compare_documents" },
      { id: "edit_file", label: "edit_file" },
      { id: "write_file", label: "write_file" },
      { id: "create_excel", label: "create_excel" },
      { id: "create_csv", label: "create_csv" },
      { id: "create_word", label: "create_word" },
      { id: "create_pdf", label: "create_pdf" },
      { id: "delete_file", label: "delete_file" },
    ],
  },
  {
    titleEn: "Search & Git",
    titleEs: "Búsqueda y Git",
    tools: [
      { id: "list_files", label: "list_files" },
      { id: "find_files", label: "find_files" },
      { id: "grep_search", label: "grep_search" },
      { id: "git_diff", label: "git_diff" },
    ],
  },
  {
    titleEn: "Terminal",
    titleEs: "Terminal",
    tools: [{ id: "run_cmd", label: "run_cmd" }],
  },
  {
    titleEn: "Web & Browser",
    titleEs: "Web y Navegador",
    tools: [
      { id: "web_search", label: "web_search" },
      { id: "fetch_url", label: "fetch_url" },
      { id: "browser_action", label: "browser_action" },
    ],
  },
  {
    titleEn: "Research notebook",
    titleEs: "Cuaderno de investigación",
    tools: [
      { id: "research_record", label: "research_record" },
      { id: "research_recall", label: "research_recall" },
    ],
  },
  {
    titleEn: "Security & Reverse Engineering (Ghidra / Binary / Debug)",
    titleEs: "Ingeniería Pro y Ciberseguridad (Ghidra / Binary / Debug)",
    tools: [
      { id: "binary_inspect", label: "binary_inspect" },
      { id: "code_symbols", label: "code_symbols" },
      { id: "git_log", label: "git_log" },
      { id: "debug_crash", label: "debug_crash" },
      { id: "differential_test", label: "differential_test" },
    ],
  },
  {
    titleEn: "Data & Sandbox (SQL / Docker)",
    titleEs: "Datos y Sandbox (SQL / Docker)",
    tools: [
      { id: "sql_query", label: "sql_query" },
      { id: "docker_exec", label: "docker_exec" },
    ],
  },
];

const TOOL_PRESETS: Record<string, string[]> = {
  Coder: [
    "list_files",
    "find_files",
    "grep_search",
    "code_symbols",
    "read_file",
    "edit_file",
    "write_file",
    "delete_file",
    "run_cmd",
    "git_diff",
  ],
  "Bug Hunter": [
    "find_files",
    "grep_search",
    "code_symbols",
    "binary_inspect",
    "read_file",
    "write_file",
    "git_log",
    "git_diff",
    "debug_crash",
    "differential_test",
    "run_cmd",
  ],
  "Reverse / Ghidra": [
    "binary_inspect",
    "debug_crash",
    "differential_test",
    "code_symbols",
    "grep_search",
    "read_file",
    "write_file",
    "run_cmd",
  ],
  "QA / Browser": [
    "read_file",
    "run_cmd",
    "browser_action",
    "fetch_url",
    "git_diff",
  ],
  Research: ["web_search", "fetch_url", "browser_action", "read_file", "write_file", "research_record", "research_recall"],
  Full: TOOL_GROUPS.flatMap((g) => g.tools.map((t) => t.id)),
};

const MCP_PRESETS: Record<
  string,
  { serverName: string; command: string; args: string; envJson: string; allowedTools: string }
> = {
  "Ghidra (GhidraMCP)": {
    serverName: "ghidra",
    command: "python",
    args: "bridge_mcp_ghidra.py --ghidra-server http://127.0.0.1:8080/",
    envJson: "{}",
    allowedTools: "",
  },
  "Radare2 (r2mcp)": {
    serverName: "r2",
    command: "r2mcp",
    args: "",
    envJson: "{}",
    allowedTools: "",
  },
  "clangd (C++ LSP)": {
    serverName: "clangd",
    command: "uvx",
    args: "mcp-language-server --lsp clangd --workspace .",
    envJson: "{}",
    allowedTools: "",
  },
  Filesystem: {
    serverName: "filesystem",
    command: "npx",
    args: "-y @modelcontextprotocol/server-filesystem .",
    envJson: "{}",
    allowedTools: "",
  },
  GitHub: {
    serverName: "github",
    command: "npx",
    args: "-y @modelcontextprotocol/server-github",
    envJson: '{\n  "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"\n}',
    allowedTools: "",
  },
  Jira: {
    serverName: "jira",
    command: "uvx",
    args: "mcp-atlassian",
    envJson:
      '{\n  "JIRA_URL": "${JIRA_URL}",\n  "JIRA_USERNAME": "${JIRA_EMAIL}",\n  "JIRA_API_TOKEN": "${JIRA_TOKEN}"\n}',
    allowedTools: "jira_get_issue, jira_add_comment, jira_search",
  },
};

function WorkspaceField({
  label,
  value,
  placeholder,
  onChange,
}: {
  label: string;
  value: string;
  placeholder?: string;
  onChange: (val: string) => void;
}) {
  const { locale } = useI18n();
  const handlePick = async () => {
    try {
      const picked = await invoke<string | null>("pick_folder", {
        initialDir: value && value !== "." ? value : null,
      });
      if (picked) onChange(picked);
    } catch {
      // ignore cancel/error
    }
  };

  return (
    <label className="field">
      <span>{label}</span>
      <div className="u-row-6">
        <input
          type="text"
          className="u-flex-1 u-min-0"
          placeholder={placeholder}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <button
          type="button"
          className="btn-secondary"
          style={{ padding: "0 8px", flexShrink: 0 }}
          title={locale === "es" ? "Elegir carpeta…" : "Choose folder…"}
          aria-label={locale === "es" ? "Elegir carpeta" : "Choose folder"}
          onClick={handlePick}
        >
          <FolderOpen size={14} />
        </button>
      </div>
    </label>
  );
}

function WorkerTools({ tools, label, onChange }: {
  tools: string[];
  label: string;
  onChange: (tools: string[]) => void;
}) {
  const [draft, setDraft] = useState(() => tools.join(", "));
  return (
    <label className="field">
      <span>{label}</span>
      <textarea rows={3} value={draft} onChange={(event) => {
        setDraft(event.target.value);
        onChange(event.target.value.split(/[,\n]/).map((tool) => tool.trim()).filter(Boolean));
      }} />
    </label>
  );
}

export function Inspector({ onStartHarness, onShowConsole, onHighlightEdge }: {
  onStartHarness: () => void;
  onShowConsole: () => void;
  onHighlightEdge: (edgeId: string | null) => void;
}) {
  const { locale } = useI18n();
  const { getZoom, setCenter } = useReactFlow();
  const workflowName = useGraphStore((s) => s.workflowName);
  const runStatus = useGraphStore((s) => s.runStatus);
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const nodes = useGraphStore((s) => s.nodes);
  const edges = useGraphStore((s) => s.edges);
  const selectedNodeId = useGraphStore((s) => s.selectedNodeId);
  const setSelectedNodeId = useGraphStore((s) => s.setSelectedNodeId);
  const executionResult = useGraphStore((s) => s.selectedNodeId ? s.nodeResults[s.selectedNodeId] : undefined);
  const updateNodeTitle = useGraphStore((s) => s.updateNodeTitle);
  const updateNodeConfig = useGraphStore((s) => s.updateNodeConfig);
  const deleteNode = useGraphStore((s) => s.deleteNode);
  const duplicateNode = useGraphStore((s) => s.duplicateNode);
  const connect = useGraphStore((s) => s.onConnect);
  const attachResourceToNode = useGraphStore((s) => s.attachResourceToNode);
  const openTuningModal = useGraphStore((s) => s.openTuningModal);
  const setEditingCustomNode = useGraphStore((s) => s.setEditingCustomNode);
  const setActiveModelPath = useGraphStore((s) => s.setActiveModelPath);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);

  const [openWorker, setOpenWorker] = useState<{ nodeId: string; index: number } | null>(null);
  const [navigation, setNavigation] = useState<{ current: string; previous: string[] } | null>(null);
  useEffect(() => {
    setNavigation((history) => history?.current === selectedNodeId ? history : null);
    onHighlightEdge(null);
  }, [selectedNodeId, onHighlightEdge]);

  const [scannedModels, setScannedModels] = useState<LocalModelFile[] | null>(
    null
  );
  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [runtimeLabel, setRuntimeLabel] = useState<string>("llama.cpp");

  useEffect(() => {
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => setScannedModels(list.filter((m) => !isLocalProjector(m))))
      .catch(() => setScannedModels([]));
    invoke<CloudProviderConfig[]>("get_cloud_providers")
      .then((list) => setCloudProviders(list))
      .catch(() => setCloudProviders([]));
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then((snap) => {
        const inst = snap.installed ?? [];
        const picked =
          selectedBackend !== "auto"
            ? inst.find((r) => r.backend === selectedBackend) ?? inst[0]
            : inst.find((r) => r.backend === "cuda") ??
              inst.find((r) => r.backend === "vulkan") ??
              inst.find((r) => r.backend === "metal") ??
              inst[0];
        if (picked) {
          setRuntimeLabel(`llama.cpp ${picked.backend}`);
        } else {
          setRuntimeLabel(`llama.cpp ${selectedBackend}`);
        }
      })
      .catch(() => {});
  }, [selectedNodeId, selectedBackend]);
  const [discoveredSkills, setDiscoveredSkills] = useState<
    SkillSummary[] | null
  >(null);
  const [mcpTools, setMcpTools] = useState<McpToolInfo[] | null>(null);
  const [mcpTesting, setMcpTesting] = useState(false);
  const [mcpError, setMcpError] = useState<string | null>(null);
  const [savedWorkflows, setSavedWorkflows] = useState<
    { name: string; path: string }[] | null
  >(null);

  const handleScanWorkflows = async () => {
    try {
      const list = await invoke<{ name: string; path: string }[]>(
        "list_saved_workflows"
      );
      setSavedWorkflows(list);
    } catch {
      setSavedWorkflows([]);
    }
  };

  const node = nodes.find((n) => n.id === selectedNodeId);

  const workspacePath = String(
    nodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? "."
  );

  const handleScanSkills = async () => {
    try {
      const skills = await invoke<SkillSummary[]>("list_skills", {
        workspace: workspacePath,
      });
      setDiscoveredSkills(skills);
    } catch {
      setDiscoveredSkills([]);
    }
  };

  const handleTestMcp = async (cfg: Record<string, unknown>) => {
    setMcpTesting(true);
    setMcpError(null);
    setMcpTools(null);
    try {
      let envObj: Record<string, string> = {};
      try {
        envObj = JSON.parse(String(cfg.envJson ?? "{}"));
      } catch {
        throw new Error(L("The Env JSON field is not valid JSON.", "El campo Env JSON no es un JSON válido."));
      }
      let headersObj: Record<string, string> = {};
      try {
        headersObj = JSON.parse(String(cfg.headersJson ?? "{}"));
      } catch {
        throw new Error(L("The Headers JSON field is not valid JSON.", "El campo Headers JSON no es un JSON válido."));
      }
      const args = String(cfg.args ?? "")
        .trim()
        .split(/\s+/)
        .filter(Boolean);
      const allowedTools = String(cfg.allowedTools ?? "")
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);

      const tools = await invoke<McpToolInfo[]>("test_mcp_server", {
        config: {
          name: String(cfg.serverName ?? "mcp"),
          command: String(cfg.command ?? ""),
          args,
          env: envObj,
          allowedTools,
          url: String(cfg.url ?? "").trim(),
          connection: String(cfg.connection ?? "").trim(),
          headers: headersObj,
          allowPrivateNetwork: cfg.allowPrivateNetwork === true,
        },
        workspace: workspacePath,
      });
      setMcpTools(tools);
    } catch (err) {
      setMcpError(err instanceof Error ? err.message : String(err));
    } finally {
      setMcpTesting(false);
    }
  };

  const taskNode = nodes.find((item) => item.data.kind === "task_input");
  const modelNode = nodes.find((item) => item.data.kind === "local_model");
  const jumpToNode = (target: LoorsFlowNode) => {
    setSelectedNodeId(target.id);
    void setCenter(
      target.position.x + (target.measured?.width ?? 224) / 2,
      target.position.y + (target.measured?.height ?? 80) / 2,
      { zoom: Math.max(0.7, getZoom()), duration: 180 }
    );
  };
  // Model picker shared by the Model node editor and the setup checklist.
  const renderModelSelect = (target: LoorsFlowNode, ariaLabel?: string) => {
    const current = String(target.data.config.modelPath ?? "");
    return (
      <select
        className="u-flex-1 u-min-0"
        aria-label={ariaLabel}
        value={current === NODE_BLUEPRINTS.local_model.defaultConfig.modelPath ? "" : current}
        onChange={(e) => {
          const val = e.target.value;
          if (val === "__open_hub__") {
            window.dispatchEvent(new CustomEvent("loors:open-models-modal"));
            return;
          }
          const shortTitle = val.startsWith("cloud::")
            ? val.split("::").slice(1).join("/")
            : val.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "Local Model (GGUF)";
          updateNodeTitle(target.id, shortTitle);
          updateNodeConfig(target.id, { modelPath: val });
          if (val) setActiveModelPath(val);
        }}
      >
        <option value="">{L("Select local or API model...", "Seleccionar modelo local o API...")}</option>
        {cloudProviders
          .filter((p) => p.enabled && p.models.length > 0)
          .map((p) => (
            <optgroup key={p.id} label={`API · ${p.name}`}>
              {p.models.map((mid) => {
                const uri = `cloud::${p.id}::${mid}`;
                return (
                  <option key={uri} value={uri}>
                    {mid} ({p.name.split(" ")[0]})
                  </option>
                );
              })}
            </optgroup>
          ))}
        {(scannedModels ?? []).map((m) => (
          <option key={m.path} value={m.path}>
            {m.name} ({(m.size_mb / 1024).toFixed(1)} GB)
          </option>
        ))}
        {current.trim() &&
          !(scannedModels ?? []).some((m) => m.path === current) &&
          !cloudProviders.some((p) =>
            p.enabled && p.models.some((mid) => `cloud::${p.id}::${mid}` === current)
          ) && (
            <option value={current}>
              {current.startsWith("cloud::")
                ? current.split("::").slice(1).join("/")
                : current.split(/[\\/]/).pop()}
            </option>
          )}
        <option value="__open_hub__">{L("Browse models or configure an API…", "Explorar modelos o configurar una API…")}</option>
      </select>
    );
  };

  const followConnection = (target: LoorsFlowNode) => {
    if (!node || target.id === node.id) return;
    const previous = navigation?.current === node.id ? navigation.previous : [];
    setNavigation({ current: target.id, previous: [...previous, node.id] });
    jumpToNode(target);
  };

  if (!node) {
    if (!nodes.length) {
      return (
        <div className="loors-inspector harness-overview">
          <div className="harness-overview-head">
            <h2>{L("Start a harness", "Empieza un arnés")}</h2>
            <p>{L("Give an agent a task you can run again.", "Dale al agente una tarea que puedas volver a ejecutar.")}</p>
          </div>
          <div className="harness-overview-flow">
            <span>{L("Task", "Tarea")}</span><ChevronRight size={12} />
            <span>{L("Agent", "Agente")}</span><ChevronRight size={12} />
            <span>{L("Output", "Salida")}</span>
          </div>
          <button type="button" className="btn-primary harness-overview-action" onClick={onStartHarness}>
            <Plus size={14} /> {L("Create a starter harness", "Crear un arnés básico")}
          </button>
        </div>
      );
    }

    const readiness = getHarnessReadiness(nodes, edges, locale);
    const { hasProject, hasTask, modelIssueNode, otherIssue } = readiness;
    const otherIssueNode = nodes.find((item) => item.id === otherIssue?.nodeId);
    const project = String(taskNode?.data.config.workspace ?? "").trim();
    const running = runStatus === "running";
    const hasRun = runStatus !== "idle";
    const steps = [
      ...(taskNode ? [hasProject, hasTask] : []),
      ...(modelNode || modelIssueNode ? [!modelIssueNode] : []),
    ];
    const doneCount = steps.filter(Boolean).length;
    const stepMark = (done: boolean, index: number) => (
      <span className={`setup-step-mark ${done ? "is-done" : ""}`} aria-hidden="true">
        {done ? <Check size={12} strokeWidth={2.6} /> : index}
      </span>
    );
    let stepIndex = 0;

    return (
      <div className="loors-inspector harness-overview">
        <div className="harness-overview-head">
          <div className="harness-overview-title">
            <h2 title={workflowName}>{workflowName}</h2>
            <span className="harness-overview-status" data-state={running ? "running" : readiness.ready ? "ready" : "blocked"}>
              {running ? L("Running", "En ejecución") : readiness.ready ? L("Ready to run", "Listo para ejecutar") : L("Setup needed", "Por configurar")}
            </span>
          </div>
          {steps.length > 0 && (
            <div className="setup-progress" aria-label={L(`${doneCount} of ${steps.length} steps done`, `${doneCount} de ${steps.length} pasos listos`)}>
              <div className="setup-progress-track">
                <span style={{ width: `${(doneCount / steps.length) * 100}%` }} />
              </div>
              <small>{L(`${doneCount} of ${steps.length} ready`, `${doneCount} de ${steps.length} listos`)}</small>
            </div>
          )}
        </div>

        <ol className="setup-checklist">
          {taskNode && (
            <li className={`setup-step ${hasProject ? "is-done" : ""}`}>
              {stepMark(hasProject, ++stepIndex)}
              <div className="setup-step-body">
                <WorkspaceField
                  label={L("Project folder", "Carpeta del proyecto")}
                  value={project === "." ? "" : project}
                  placeholder={L("Folder the agent works in", "Carpeta en la que trabaja el agente")}
                  onChange={(val) => updateNodeConfig(taskNode.id, { workspace: val })}
                />
              </div>
            </li>
          )}
          {taskNode && (
            <li className={`setup-step ${hasTask ? "is-done" : ""}`}>
              {stepMark(hasTask, ++stepIndex)}
              <div className="setup-step-body">
                <label className="field">
                  <span>{L("What should the agent do?", "¿Qué debe hacer el agente?")}</span>
                  <textarea
                    rows={4}
                    placeholder={L("Fix the failing tests and make sure the build passes", "Arregla los tests que fallan y comprueba que el build pasa")}
                    value={String(taskNode.data.config.prompt ?? "")}
                    onChange={(e) => updateNodeConfig(taskNode.id, { prompt: e.target.value })}
                  />
                </label>
              </div>
            </li>
          )}
          {(modelNode || modelIssueNode) && (
            <li className={`setup-step ${modelIssueNode ? "" : "is-done"}`}>
              {stepMark(!modelIssueNode, ++stepIndex)}
              <div className="setup-step-body">
                <div className="field">
                  <span>{L("Model", "Modelo")}</span>
                  {modelIssueNode && modelIssueNode.data.kind !== "local_model" ? (
                    <button type="button" className="btn-secondary" onClick={() => jumpToNode(modelIssueNode)}>
                      {L(`Connect a model to “${modelIssueNode.data.title}”`, `Conecta un modelo a «${modelIssueNode.data.title}»`)}
                      <ChevronRight size={14} />
                    </button>
                  ) : modelNode ? (
                    <div className="u-row-6">{renderModelSelect(modelNode, L("Model", "Modelo"))}</div>
                  ) : null}
                </div>
              </div>
            </li>
          )}
        </ol>

        {otherIssue && (
          <div className="setup-issue" role="status">
            <ShieldAlert size={16} aria-hidden="true" />
            <span>{otherIssue.message}</span>
            {otherIssueNode && (
              <button type="button" className="harness-overview-link" onClick={() => jumpToNode(otherIssueNode)}>
                {L("Review", "Revisar")} <ChevronRight size={14} />
              </button>
            )}
          </div>
        )}

        {running && (
          <button type="button" className="btn-secondary harness-overview-action" onClick={onShowConsole}>
            <Play size={14} /> {L("Open console", "Abrir consola")}
          </button>
        )}
        {hasRun && !running && (
          <button type="button" className="harness-overview-link" onClick={onShowConsole}>
            {L("View last run", "Ver última ejecución")}
          </button>
        )}
        <button type="button" className="harness-overview-link" onClick={onStartHarness}>
          <Plus size={14} /> {L("New harness", "Nuevo arnés")}
        </button>
      </div>
    );
  }

  const cfg = node.data.config;
  const blueprint = NODE_BLUEPRINTS[node.data.kind];
  const createsTable = node.data.kind === "create_excel" || node.data.kind === "create_csv";
  const createsDocument = createsTable || node.data.kind === "create_word" || node.data.kind === "create_pdf";
  const readsDocument = node.data.kind === "read_document";
  const typeLabel = getNodeLabel(node.data.kind, locale);
  const nodeTitle = node.data.title === blueprint.label ? typeLabel : node.data.title;
  const requiresModel = node.data.kind === "agent" || node.data.kind === "llm_judge" || node.data.kind === "llm_dispatcher";
  const nodeEdges = edges.filter((edge) => edge.source === node.id || edge.target === node.id);
  const modelEdge = nodeEdges.find((edge) => edge.target === node.id && edge.targetHandle === "model_ref");
  const connectedModel = nodes.find((item) => item.id === modelEdge?.source);
  const nodeIssues = validateGraphBeforeRun(nodes, edges, locale).filter((issue) => issue.nodeId === node.id);
  const fieldWarning = (
    field: NonNullable<GraphValidationIssue["field"]>,
    english: string
  ) => {
    const issue = nodeIssues.find((item) => item.field === field);
    return issue && <small className="inspector-port-warning">{L(english, issue.message)}</small>;
  };
  const previousId = navigation?.current === node.id ? navigation.previous[navigation.previous.length - 1] : undefined;
  const previousNode = nodes.find((item) => item.id === previousId);
  const displayTitle = (item: LoorsFlowNode) => item.data.title === NODE_BLUEPRINTS[item.data.kind].label
    ? getNodeLabel(item.data.kind, locale) : item.data.title;
  const renderConnection = (peer: LoorsFlowNode, edgeId: string, incoming: boolean, peerPort?: PortSpec) => (
    <button key={edgeId} type="button" className="inspector-connection"
      onMouseEnter={() => onHighlightEdge(edgeId)}
      onMouseLeave={(event) => { if (!event.currentTarget.matches(":focus-visible")) onHighlightEdge(null); }}
      onFocus={() => onHighlightEdge(edgeId)} onBlur={() => onHighlightEdge(null)}
      onClick={() => followConnection(peer)}>
      <span className="inspector-connection-node" aria-hidden="true"><NodeIcon kind={peer.data.kind} /></span>
      <span className="inspector-connection-text">
        <strong>{displayTitle(peer)}</strong>
        {peerPort && <small>{getPortLabel(peerPort, locale, peer.data.kind)}</small>}
      </span>
      {incoming ? <ArrowDownLeft size={14} aria-hidden="true" /> : <ArrowUpRight size={14} aria-hidden="true" />}
    </button>
  );
  const renderPorts = (title: string, direction: "input" | "output", ports: PortSpec[]) => {
    if (!ports.length) return null;
    const incoming = direction === "input";
    return (
      <section className="inspector-port-group" aria-label={title}>
        <h3>{title}</h3>
        <ul className="inspector-connections">
          {ports.map((port) => {
            const isResource = port.id.endsWith("_ref");
            const isBranch = port.kind === "true" || port.kind === "false" || port.kind === "retry";
            const Icon = isResource ? PlugZap : isBranch ? GitBranch : port.kind === "data" ? Database : Play;
            const connections = nodeEdges.filter((edge) => incoming
              ? edge.target === node.id && (edge.targetHandle ?? blueprint.inputs[0]?.id) === port.id
              : edge.source === node.id && (edge.sourceHandle ?? blueprint.outputs[0]?.id) === port.id);
            const issue = nodeIssues.find((item) => item.port?.direction === direction && item.port.id === port.id);
            return (
              <li key={port.id} className="inspector-port-row"
                style={{ "--inspector-port-color": PORT_COLORS[port.kind] } as CSSProperties}>
                <span className="inspector-port-label">
                  <Icon size={14} aria-hidden="true" />
                  <span>
                    {getPortLabel(port, locale, node.data.kind)}
                    {!incoming && isBranch && executionResult?.out_port === port.id && (
                      <small className="inspector-port-result">{L("Last selected", "Última elegida")}</small>
                    )}
                  </span>
                </span>
                <div className="inspector-port-connections">
                  {connections.map((edge) => {
                    const peer = nodes.find((item) => item.id === (incoming ? edge.source : edge.target));
                    if (!peer) return null;
                    const peerPorts = incoming ? getVisibleNodePorts(peer.id, peer.data, edges).outputs : getVisibleNodePorts(peer.id, peer.data, edges).inputs;
                    const peerHandle = incoming ? edge.sourceHandle : edge.targetHandle;
                    const peerPort = peerHandle ? peerPorts.find((item) => item.id === peerHandle) : peerPorts[0];
                    return renderConnection(peer, edge.id, incoming, peerPort);
                  })}
                  {!connections.length && !issue && <small className="inspector-port-empty">{L("Unconnected", "Sin conectar")}</small>}
                  {issue && <small className="inspector-port-warning">{L(
                    node.data.kind === "loop_guard" ? "Connect this port back to close the loop." : "Connect this port to the next step.",
                    issue.message,
                  )}</small>}
                </div>
              </li>
            );
          })}
        </ul>
      </section>
    );
  };
  const visiblePorts = getVisibleNodePorts(node.id, node.data, nodeEdges);
  const inputs = visiblePorts.inputs.filter((port) => !(requiresModel && port.id === "model_ref"));
  const resourceInputs = inputs.filter((port) => port.id.endsWith("_ref"));
  const flowInputs = inputs.filter((port) => !resourceInputs.includes(port));
  const configuredResources = resourceInputs.filter((port) => nodeEdges.some(
    (edge) => edge.target === node.id && edge.targetHandle === port.id,
  ));
  const availableResources = resourceInputs.filter((port) => !configuredResources.includes(port));
  const consumers = visiblePorts.outputs.filter((port) => isResourceKind(node.data.kind) && port.id.endsWith("_ref"));
  const outputs = visiblePorts.outputs.filter((port) => !consumers.includes(port));
  const hasBranches = outputs.length > 1 && !outputs.some((port) => port.kind === "exec");
  const branches = hasBranches && renderPorts(L("Branches", "Ramas"), "output", outputs);
  const valuePort = visiblePorts.outputs.find((port) => port.id === executionResult?.value_port);
  const selectedPort = visiblePorts.outputs.find((port) => port.id === executionResult?.out_port);
  const addModel = () => {
    attachResourceToNode(node.id, "local_model");
    const state = useGraphStore.getState();
    const model = state.nodes.find((item) => item.id === state.selectedNodeId);
    if (model) jumpToNode(model);
  };

  const canConvertCustom =
    node.data.kind === "shell" || node.data.kind === "http_request";

  const handleConvertToCustom = () => {
    const def: CustomNodeDef =
      node.data.kind === "shell"
        ? {
            id: "",
            label: `${node.data.title} Custom`,
            category: "Custom",
            accent: "#f472b6",
            description: "Script reutilizable convertido desde Shell",
            runner: "shell",
            commandTemplate: String(cfg.command ?? "echo {{args}}"),
            promptTemplate: "",
            httpMethod: "POST",
            httpUrl: "",
            httpHeaders: "{}",
            httpBody: "{}",
            branchOnExit: true,
            fields: [
              {
                key: "args",
                label: "Argumentos",
                fieldType: "text",
                defaultValue: "",
              },
            ],
          }
        : {
            id: "",
            label: `${node.data.title} Custom`,
            category: "Custom",
            accent: "#38bdf8",
            description: "Llamada HTTP reutilizable convertida desde HTTP Request",
            runner: "http",
            commandTemplate: "",
            promptTemplate: "",
            httpMethod: String(cfg.method ?? "POST"),
            httpUrl: String(cfg.url ?? ""),
            httpHeaders: String(cfg.headersJson ?? "{}"),
            httpBody: String(cfg.bodyTemplate ?? "{}"),
            branchOnExit: false,
            fields: [],
          };
    setEditingCustomNode(def);
  };

  const toggleTool = (tool: string) => {
    const current = Array.isArray(cfg.tools) ? (cfg.tools as string[]) : [];
    const next = current.includes(tool)
      ? current.filter((t) => t !== tool)
      : [...current, tool];
    updateNodeConfig(node.id, { tools: next });
  };

  return (
    <div className="loors-inspector">
      <div className="inspector-head">
        <div className="inspector-identity">
          <span className="inspector-node-icon" style={{ color: blueprint.accent }}><NodeIcon kind={node.data.kind} /></span>
          <div>
            <input className="inspector-name" type="text" aria-label={L("Node name", "Nombre del nodo")}
              value={nodeTitle} onChange={(event) => updateNodeTitle(node.id, event.target.value)} />
            <span>{typeLabel}</span>
          </div>
        </div>
        <div className="inspector-head-actions">
          {!isResourceKind(node.data.kind) && (
            <button type="button" className="btn-secondary"
              title={L("Reuses previous outputs", "Reutiliza salidas previas")}
              onClick={() => window.dispatchEvent(new CustomEvent("loors:run-workflow", {
                detail: { startNodeId: node.id },
              }))}>
              <Play size={14} /> {L("Run from here", "Ejecutar desde aquí")}
            </button>
          )}
          <details key={node.id} className="inspector-node-actions">
            <summary className="icon-btn" title={L("Node actions", "Acciones del nodo")} aria-label={L("Node actions", "Acciones del nodo")}>
              <MoreHorizontal size={16} />
            </summary>
            <div className="inspector-node-menu" onClick={(event) => {
              if (event.target instanceof Element && event.target.closest("button")) {
                event.currentTarget.closest("details")?.removeAttribute("open");
              }
            }}>
              {canConvertCustom && (
                <button type="button" onClick={handleConvertToCustom}>
                  <Star size={14} /> {L("Save as reusable node", "Guardar como nodo reutilizable")}
                </button>
              )}
              <button type="button" onClick={() => duplicateNode(node.id)}>
                <Copy size={14} /> {L("Duplicate", "Duplicar")}
              </button>
              <button type="button" className="danger" onClick={() => deleteNode(node.id)}>
                <Trash2 size={14} /> {L("Delete node", "Eliminar nodo")}
              </button>
            </div>
          </details>
        </div>
      </div>

      <div className="inspector-body">
        <button type="button" className="harness-overview-link" onClick={() => setSelectedNodeId(null)}>
          <ArrowDownLeft size={14} /> {L("Harness overview", "Resumen del arnés")}
        </button>
        {previousNode && (
          <button type="button" className="harness-overview-link" onClick={() => {
            setNavigation({ current: previousNode.id, previous: navigation?.previous.slice(0, -1) ?? [] });
            jumpToNode(previousNode);
          }}>
            <ArrowLeft size={14} /> {L("Back to", "Volver a")} {displayTitle(previousNode)}
          </button>
        )}
        {requiresModel && (
          <div className="inspector-model-link" data-missing={!connectedModel}>
            <span>{L("Model", "Modelo")}</span>
            {connectedModel && modelEdge ? renderConnection(connectedModel, modelEdge.id, true) : (
              <>
                <strong>{L("Connect a model", "Falta conectar un modelo")}</strong>
                {nodes.some((item) => item.data.kind === "local_model") && (
                  <select aria-label={L("Connect an existing model", "Conectar un modelo existente")} value="" onChange={(event) => {
                    if (event.target.value) connect({
                      source: event.target.value, sourceHandle: "model_ref",
                      target: node.id, targetHandle: "model_ref",
                    });
                  }}>
                    <option value="" disabled>{L("Choose an existing model…", "Elegir un modelo existente…")}</option>
                    {nodes.filter((item) => item.data.kind === "local_model").map((model) => (
                      <option key={model.id} value={model.id}>{model.data.title} · {String(model.data.config.modelPath ?? "").split(/[\\/]/).pop() || L("Unconfigured", "Sin configurar")}</option>
                    ))}
                  </select>
                )}
                <button type="button" className="btn-secondary" onClick={addModel}>
                  <Plus size={14} /> {L("Add model", "Añadir modelo")}
                </button>
              </>
            )}
          </div>
        )}
        {renderPorts(L("Resources", "Recursos"), "input", configuredResources)}
        {availableResources.length > 0 && (
          <details key={`available-resources-${node.id}`} className="inspector-disclosure">
            <summary>{L("Available resource ports", "Puertos de recursos disponibles")}</summary>
            {renderPorts(L("Resources", "Recursos"), "input", availableResources)}
          </details>
        )}

        {node.data.kind === "workspace" && (
          <>
            <WorkspaceField
              label={L("Project folder (Workspace)", "Carpeta del proyecto (Workspace)")}
              value={String(cfg.path ?? "")}
              placeholder={L("e.g. C:\\Users\\...\\my-project", "Ej: C:\\Users\\...\\mi-proyecto")}
              onChange={(val) => updateNodeConfig(node.id, { path: val })}
            />
            <label className="check-inline">
              <input
                type="checkbox"
                checked={cfg.inlineExec === true}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inlineExec: e.target.checked })
                }
              />
              <span>{L("Use as inline step (show exec ports)", "Usar como paso en línea (mostrar puertos exec)")}</span>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Dos formas de usarlo:
                  <br />• <strong>Enchufable</strong>: conecta su puerto <code>workspace</code> al puerto <code>workspace</code> de un Agent, Shell o RAG.
                  <br />• <strong>En línea</strong>: activa el check arriba para encadenar <code>exec → exec</code>.
                </>
              ) : (
                <>
                  Two ways to use it:
                  <br />• <strong>Pluggable</strong>: connect its <code>workspace</code> port to the <code>workspace</code> port of an Agent, Shell, or RAG node.
                  <br />• <strong>Inline</strong>: enable the toggle above to chain <code>exec → exec</code>.
                </>
              )}
            </div>
          </>
        )}

        {node.data.kind === "task_input" && (
          <>
            <WorkspaceField
              label={L("Project folder", "Carpeta del proyecto")}
              value={String(cfg.workspace ?? "")}
              placeholder="Ej: C:\Users\...\mi-proyecto"
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            {fieldWarning("workspace", "Choose a valid project folder.")}
            <label className="field">
              <span>{L("What should the agent do?", "¿Qué debe hacer el agente?")}</span>
              <textarea
                rows={5}
                value={String(cfg.prompt ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { prompt: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Files to keep from this run", "Archivos a conservar de este run")}</span>
              <textarea
                rows={2}
                placeholder="report.pdf, out/*.csv"
                value={String(cfg.artifacts ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { artifacts: e.target.value })}
              />
              <small>{L("Paths inside the project folder; * works in the file name. Files the run creates or changes can be downloaded from the Inbox.", "Rutas dentro de la carpeta del proyecto; * vale en el nombre. Los archivos que el run cree o cambie se descargan desde la Bandeja.")}</small>
            </label>
            <details className="inspector-disclosure">
              <summary>{L("Publish for operators", "Publicar para operadores")}</summary>
              <label className="field">
                <span>{L("Operators can launch this workflow from the Inbox", "Los operadores pueden lanzar este flujo desde la Bandeja")}</span>
                <input
                  type="checkbox"
                  checked={cfg.publishedForOperators === true}
                  onChange={(e) => updateNodeConfig(node.id, { publishedForOperators: e.target.checked })}
                />
              </label>
              <label className="field">
                <span>{L("Description", "Descripción")}</span>
                <input
                  type="text"
                  value={String(cfg.description ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { description: e.target.value })}
                />
              </label>
              <label className="field">
                <span>{L("Inputs (JSON Schema)", "Entradas (JSON Schema)")}</span>
                <textarea
                  rows={5}
                  placeholder={'{"type":"object","required":["month"],"properties":{"month":{"type":"string","title":"Month"}}}'}
                  value={String(cfg.inputSchema ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { inputSchema: e.target.value })}
                />
                <small>{L("Use {{input.name}} in the instructions above to place a value; otherwise the inputs are appended.", "Usa {{input.nombre}} en las instrucciones de arriba para colocar un valor; si no, se añaden al final.")}</small>
              </label>
            </details>
            {modelNode && (
              <button type="button" className="btn-secondary harness-next-step" onClick={() => jumpToNode(modelNode)}>
                {L("Next: choose a model", "Siguiente: elegir un modelo")} <ArrowUpRight size={14} />
              </button>
            )}
            <details className="inspector-disclosure">
              <summary>{L("Run limits", "Límites de ejecución")}</summary>
              <div className="u-grid-2">
                <label className="field">
                  <span>{locale === "es" ? "Límite llamadas LLM (0 = ∞)" : "Max LLM calls (0 = ∞)"}</span>
                  <input
                    type="number"
                    min="0"
                    max="1000"
                    value={Number(cfg.maxLlmCalls ?? 0)}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        maxLlmCalls: Math.max(0, Number(e.target.value)),
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>{locale === "es" ? "Timeout máx. min (0 = ∞)" : "Max run mins (0 = ∞)"}</span>
                  <input
                    type="number"
                    min="0"
                    max="1440"
                    value={Number(cfg.maxRunMinutes ?? 0)}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        maxRunMinutes: Math.max(0, Number(e.target.value)),
                      })
                    }
                  />
                </label>
              </div>
            </details>
          </>
        )}

        {node.data.kind === "trigger" && (() => {
          const tType = String(cfg.triggerType ?? "webhook");
          const port = Number(cfg.webhookPort ?? 14290);
          const mins = Number(cfg.intervalMinutes ?? 30);
          const emailMode = String(cfg.emailMode ?? "webhook");
          const emailPort = Number(cfg.emailWebhookPort ?? 14291);
          const emailPollSecs = Number(cfg.emailPollSeconds ?? 60);
          const concurrencyPolicy = String(cfg.concurrencyPolicy ?? "");
          const maxConcurrent = Number(cfg.maxConcurrent ?? 2);

          return (
            <>
              <label className="field">
                <span>{L("Trigger type", "Tipo de disparador")}</span>
                <select
                  value={tType}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { triggerType: e.target.value })
                  }
                >
                  <option value="webhook">{L("Local HTTP Webhook (POST /trigger)", "Webhook HTTP local (POST /trigger)")}</option>
                  <option value="cron">{L("Cron Schedule (e.g. 0 * * * * UTC)", "Cron embebido (ej. 0 * * * * UTC)")}</option>
                  <option value="interval">{L("Periodic Interval (every N minutes)", "Intervalo periódico (cada N minutos)")}</option>
                  <option value="telegram">{L("Telegram Bot (receive messages)", "Telegram Bot (recibir mensajes)")}</option>
                  <option value="slack">{L("Slack (Socket Mode: mentions, DMs, slash commands)", "Slack (Socket Mode: menciones, mensajes directos, comandos)")}</option>
                  <option value="email">{L("Email Inbound (IMAP, webhook or mailbox API)", "Email entrante (IMAP, webhook o API de buzón)")}</option>
                </select>
              </label>

              {tType === "webhook" ? (
                <>
                  <label className="field">
                    <span>{L("Local HTTP port (127.0.0.1)", "Puerto HTTP local (127.0.0.1)")}</span>
                    <input
                      type="number"
                      min={1024}
                      max={65535}
                      value={port}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          webhookPort: Number(e.target.value),
                        })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("Bearer Auth Token (min 32 chars)", "Token Bearer (mín. 32 caracteres)")}</span>
                    <input
                      type="password"
                      placeholder="${LOORS_WEBHOOK_TOKEN}"
                      value={String(cfg.webhookToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { webhookToken: e.target.value })
                      }
                    />
                    {fieldWarning("webhookToken", "Enter a webhook Bearer token (min 32 chars) or ${LOORS_WEBHOOK_TOKEN}.")}
                  </label>
                  <div className="hw-note">
                    Endpoint: <code>POST http://127.0.0.1:{port}/trigger</code>
                    <br />
                    {locale === "es" ? (
                      <>Requiere cabecera <code>Authorization: Bearer &lt;token&gt;</code>. Se levanta con <strong>Ejecutar</strong> o con <code>loors-cli up</code>.</>
                    ) : (
                      <>Requires <code>Authorization: Bearer &lt;token&gt;</code> header. Starts with <strong>Run</strong> or <code>loors-cli up</code>.</>
                    )}
                  </div>
                </>
              ) : tType === "cron" ? (
                <>
                  <label className="field">
                    <span>{L("Cron expression (UTC)", "Expresión Cron (UTC)")}</span>
                    <input
                      type="text"
                      placeholder="0 * * * *"
                      value={String(cfg.cronExpr ?? "0 * * * *")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { cronExpr: e.target.value })
                      }
                    />
                    {fieldWarning("cronExpr", "Enter a valid 5-field UTC cron expression (e.g. 0 * * * *) or @hourly.")}
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.runOnStart === true}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { runOnStart: e.target.checked })
                      }
                    />
                    <span>{L("Also run immediately when service starts", "Ejecutar también una vez al arrancar el servicio")}</span>
                  </label>
                  <div className="hw-note">
                    {locale === "es" ? (
                      <>
                        Formato 5 campos UTC (<code>min hora día mes día_semana</code>) o atajos <code>@hourly</code>, <code>@daily</code>, <code>@weekly</code>, <code>@monthly</code>.
                        Ejemplo cada 4 h: <code>0 */4 * * *</code>.
                      </>
                    ) : (
                      <>
                        Standard 5-field UTC format (<code>min hour dom month dow</code>) or <code>@hourly</code>, <code>@daily</code>, <code>@weekly</code>, <code>@monthly</code>.
                        Every 4 hours: <code>0 */4 * * *</code>.
                      </>
                    )}
                  </div>
                </>
              ) : tType === "interval" ? (
                <>
                  <label className="field">
                    <span>{L("Run interval (minutes)", "Intervalo de ejecución (minutos)")}</span>
                    <input
                      type="number"
                      min={1}
                      max={1440}
                      value={mins}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          intervalMinutes: Math.max(1, Number(e.target.value)),
                        })
                      }
                    />
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.runOnStart === true}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { runOnStart: e.target.checked })
                      }
                    />
                    <span>{L("Also run immediately when service starts", "Ejecutar también una vez al arrancar el servicio")}</span>
                  </label>
                  <div className="hw-note">
                    {locale === "es" ? (
                      <>Se ejecutará automáticamente cada {mins} min con <strong>Ejecutar</strong> o <code>loors-cli up</code>.</>
                    ) : (
                      <>Triggers automatically every {mins} min with <strong>Run</strong> or <code>loors-cli up</code>.</>
                    )}
                  </div>
                </>
              ) : tType === "slack" ? (
                <>
                  <label className="field">
                    <span>{L("App-level token (xapp-…, scope connections:write)", "Token de aplicación (xapp-…, scope connections:write)")}</span>
                    <input
                      type="password"
                      placeholder="${SLACK_APP_TOKEN}"
                      value={String(cfg.slackAppToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAppToken: e.target.value })}
                    />
                    {fieldWarning("slackAppToken", "Enter a Slack app-level token (xapp-…) or reference a variable.")}
                  </label>
                  <label className="field">
                    <span>{L("Bot token (xoxb-…, lets Slack notify nodes answer)", "Token del bot (xoxb-…, permite responder con nodos Notify de Slack)")}</span>
                    <input
                      type="password"
                      placeholder="${SLACK_BOT_TOKEN}"
                      value={String(cfg.slackBotToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackBotToken: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Allowed channel ID(s)", "ID(s) de canal permitidos")}</span>
                    <input
                      type="text"
                      placeholder="C0123456789, D0123456789"
                      value={String(cfg.slackAllowedChannels ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAllowedChannels: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Allowed user ID(s)", "ID(s) de usuario permitidos")}</span>
                    <input
                      type="text"
                      placeholder="U0123456789"
                      value={String(cfg.slackAllowedUsers ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAllowedUsers: e.target.value })}
                    />
                    {fieldWarning("slackAllowedChannels", "Enter at least one allowed channel or user.")}
                  </label>
                  <div className="hw-note">
                    {L(
                      "The app connects out to Slack (Socket Mode): no public URL or open port. At least one allowed channel or user is required; when both are set, both must match.",
                      "La aplicación se conecta hacia Slack (Socket Mode): no necesita URL pública ni puertos abiertos. Hace falta al menos un canal o usuario permitido; si das ambos, deben coincidir los dos.",
                    )}
                  </div>
                </>
              ) : tType === "telegram" ? (
                <>
                  <label className="field">
                    <span>Bot Token (@BotFather)</span>
                    <input
                      type="password"
                      placeholder={L("123456:ABC... or ${TELEGRAM_BOT_TOKEN}", "123456:ABC... o ${TELEGRAM_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { botToken: e.target.value })
                      }
                    />
                    {fieldWarning("botToken", "Enter a Telegram bot token or reference a token variable.")}
                  </label>
                  <label className="field">
                    <span>{L("Allowed Chat ID(s) (required)", "Chat ID(s) permitidos (obligatorio)")}</span>
                    <input
                      type="text"
                      placeholder={L("e.g. 123456789 or ${TELEGRAM_CHAT_ID}", "Ej: 123456789 o ${TELEGRAM_CHAT_ID}")}
                      value={String(cfg.allowedChatId ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          allowedChatId: e.target.value,
                        })
                      }
                    />
                    {fieldWarning("allowedChatId", "Enter at least one allowed Telegram Chat ID.")}
                  </label>
                  <div className="hw-note">
                    {locale === "es" ? (
                      <>
                        Usa long polling (<code>getUpdates</code>) con offset persistido en disco: no necesita IP pública ni puertos abiertos.
                        Acepta varios IDs separados por comas y variables <code>${"{ENV}"}</code>.
                      </>
                    ) : (
                      <>
                        Uses long polling (<code>getUpdates</code>) with persisted offset checkpoint: no public IP or open ports needed.
                        Supports comma-separated IDs and <code>${"{ENV}"}</code> variables.
                      </>
                    )}
                  </div>
                </>
              ) : (
                <>
                  <label className="field">
                    <span>{L("Email ingestion mode", "Modo de recepción de email")}</span>
                    <select
                      value={emailMode}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { emailMode: e.target.value })
                      }
                    >
                      <option value="webhook">{L("Inbound Webhook (POST /email)", "Webhook entrante (POST /email)")}</option>
                      <option value="poll_api">{L("Poll Mailbox HTTPS JSON API", "Polling a API JSON HTTPS de buzón")}</option>
                      <option value="imap">{L("IMAP Mailbox (native + attachments)", "Buzón IMAP (nativo + adjuntos)")}</option>
                    </select>
                  </label>

                  {emailMode === "imap" ? (
                    <>
                      <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
                        <label className="field">
                          <span>{L("IMAP Host", "Servidor IMAP")}</span>
                          <input
                            type="text"
                            placeholder="imap.gmail.com"
                            value={String(cfg.imapHost ?? "")}
                            onChange={(e) => updateNodeConfig(node.id, { imapHost: e.target.value })}
                          />
                          {fieldWarning("imapHost", "Enter the IMAP server host.")}
                        </label>
                        <label className="field">
                          <span>{L("Port", "Puerto")}</span>
                          <input
                            type="number"
                            min={1}
                            max={65535}
                            value={Number(cfg.imapPort ?? 993)}
                            onChange={(e) => updateNodeConfig(node.id, { imapPort: Number(e.target.value) })}
                          />
                        </label>
                      </div>
                      <label className="check-inline">
                        <input
                          type="checkbox"
                          checked={cfg.imapTls !== false}
                          onChange={(e) => updateNodeConfig(node.id, { imapTls: e.target.checked })}
                        />
                        <span>{L("Use TLS (recommended, port 993)", "Usar TLS (recomendado, puerto 993)")}</span>
                      </label>
                      <label className="field">
                        <span>{L("IMAP Username / Email", "Usuario / Email IMAP")}</span>
                        <input
                          type="text"
                          placeholder="quejas@empresa.com"
                          value={String(cfg.imapUser ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { imapUser: e.target.value })}
                        />
                        {fieldWarning("imapUser", "Enter the IMAP username.")}
                      </label>
                      <label className="field">
                        <span>{L("IMAP Password / App Password", "Contraseña IMAP / App Password")}</span>
                        <input
                          type="password"
                          placeholder="${IMAP_PASSWORD}"
                          value={String(cfg.imapPassword ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { imapPassword: e.target.value })}
                        />
                        {fieldWarning("imapPassword", "Enter the IMAP password or ${ENV_VAR}.")}
                      </label>
                      <label className="field">
                        <span>{L("OAuth connection (replaces the password)", "Conexión OAuth (sustituye a la contraseña)")}</span>
                        <input
                          type="text"
                          placeholder="ms365-mail"
                          value={String(cfg.connection ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
                        />
                      </label>
                      <div className="u-grid-2">
                        <label className="field">
                          <span>{L("Mailbox", "Carpeta")}</span>
                          <input
                            type="text"
                            placeholder="INBOX"
                            value={String(cfg.imapMailbox ?? "INBOX")}
                            onChange={(e) => updateNodeConfig(node.id, { imapMailbox: e.target.value })}
                          />
                        </label>
                        <label className="field">
                          <span>{L("Poll (sec)", "Consulta (seg)")}</span>
                          <input
                            type="number"
                            min={15}
                            max={86400}
                            value={emailPollSecs}
                            onChange={(e) => updateNodeConfig(node.id, { emailPollSeconds: Math.max(15, Number(e.target.value)) })}
                          />
                        </label>
                      </div>
                      <label className="check-inline">
                        <input
                          type="checkbox"
                          checked={cfg.imapMarkSeen === true}
                          onChange={(e) => updateNodeConfig(node.id, { imapMarkSeen: e.target.checked })}
                        />
                        <span>{L("Mark fetched emails as read (Seen)", "Marcar correos leídos como vistos (Seen)")}</span>
                      </label>
                    </>
                  ) : emailMode === "poll_api" ? (
                    <>
                      <label className="field">
                        <span>{L("Mailbox JSON API URL (HTTPS)", "URL API JSON de buzón (HTTPS)")}</span>
                        <input
                          type="text"
                          placeholder="https://graph.microsoft.com/v1.0/me/mailFolders/inbox/messages?$filter=isRead eq false"
                          value={String(cfg.emailPollUrl ?? "")}
                          onChange={(e) =>
                            updateNodeConfig(node.id, { emailPollUrl: e.target.value })
                          }
                        />
                        {fieldWarning("emailPollUrl", "Enter the HTTPS mailbox JSON API URL.")}
                      </label>
                      <label className="field">
                        <span>{L("Bearer Token (optional)", "Token Bearer (opcional)")}</span>
                        <input
                          type="password"
                          placeholder="${EMAIL_API_TOKEN}"
                          value={String(cfg.emailPollToken ?? "")}
                          onChange={(e) =>
                            updateNodeConfig(node.id, { emailPollToken: e.target.value })
                          }
                        />
                      </label>
                      <label className="field">
                        <span>{L("Poll interval (seconds)", "Intervalo de consulta (segundos)")}</span>
                        <input
                          type="number"
                          min={15}
                          max={86400}
                          value={emailPollSecs}
                          onChange={(e) =>
                            updateNodeConfig(node.id, {
                              emailPollSeconds: Math.max(15, Number(e.target.value)),
                            })
                          }
                        />
                      </label>
                    </>
                  ) : (
                    <>
                      <label className="field">
                        <span>{L("Local HTTP port (127.0.0.1)", "Puerto HTTP local (127.0.0.1)")}</span>
                        <input
                          type="number"
                          min={1024}
                          max={65535}
                          value={emailPort}
                          onChange={(e) =>
                            updateNodeConfig(node.id, {
                              emailWebhookPort: Number(e.target.value),
                            })
                          }
                        />
                      </label>
                      <label className="field">
                        <span>{L("Bearer Auth Token (min 32 chars)", "Token Bearer (mín. 32 caracteres)")}</span>
                        <input
                          type="password"
                          placeholder="${LOORS_EMAIL_TOKEN}"
                          value={String(cfg.emailAuthToken ?? "")}
                          onChange={(e) =>
                            updateNodeConfig(node.id, { emailAuthToken: e.target.value })
                          }
                        />
                        {fieldWarning("emailAuthToken", "Enter an email webhook Bearer token (min 32 chars) or ${LOORS_EMAIL_TOKEN}.")}
                      </label>
                    </>
                  )}

                  <label className="field">
                    <span>{L("Allowed senders / domains (optional)", "Remitentes o dominios permitidos (opcional)")}</span>
                    <input
                      type="text"
                      placeholder="@company.com, ops@partner.org"
                      value={String(cfg.emailAllowedSenders ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { emailAllowedSenders: e.target.value })
                      }
                    />
                  </label>
                  <div className="hw-note">
                    {emailMode === "imap" ? L("Checks the configured IMAP mailbox.", "Consulta la carpeta IMAP configurada.") : emailMode === "poll_api" ? (
                      locale === "es" ? (
                        <>Deduplica automáticamente por <code>message_id</code>/<code>id</code> (compatible con Microsoft Graph, proxies Gmail/IMAP-a-JSON y APIs corporativas).</>
                      ) : (
                        <>Automatically deduplicates by <code>message_id</code>/<code>id</code> (compatible with Microsoft Graph, Gmail/IMAP-to-JSON bridges, and custom mailbox APIs).</>
                      )
                    ) : (
                      <>
                        Endpoint: <code>POST http://127.0.0.1:{emailPort}/email</code> (JSON <code>from</code>, <code>subject</code>, <code>text</code>/<code>body</code>)
                      </>
                    )}
                  </div>
                </>
              )}

              <label className="field">
                <span>{L("Default Payload / Prompt Template", "Plantilla de Prompt / Payload")}</span>
                <textarea
                  rows={3}
                  placeholder={L("Use {{payload}} to place incoming webhook, Telegram, or email content", "Usa {{payload}} para insertar el contenido recibido del webhook, Telegram o email")}
                  value={String(cfg.payloadTemplate ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      payloadTemplate: e.target.value,
                    })
                  }
                />
              </label>

              <details className="inspector-disclosure">
                <summary>{L("Service concurrency & CLI", "Concurrencia del servicio y CLI")}</summary>
                <label className="field">
                  <span>{L("Concurrency policy", "Política de concurrencia")}</span>
                  <select
                    value={concurrencyPolicy}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { concurrencyPolicy: e.target.value })
                    }
                  >
                    <option value="">{L("Automatic (skip for cron/interval, queue for events)", "Automática (skip para cron/interval, queue para eventos)")}</option>
                    <option value="skip">{L("Skip if already running", "Omitir (skip) si ya está corriendo")}</option>
                    <option value="queue">{L("Queue incoming events (FIFO)", "Encolar eventos (queue FIFO)")}</option>
                    <option value="parallel">{L("Parallel (up to N concurrent runs)", "Paralelo (hasta N ejecuciones simultáneas)")}</option>
                  </select>
                </label>
                {concurrencyPolicy === "parallel" && (
                  <label className="field">
                    <span>{L("Max concurrent runs", "Máx. ejecuciones simultáneas")}</span>
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={maxConcurrent}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          maxConcurrent: Math.max(1, Math.min(32, Number(e.target.value))),
                        })
                      }
                    />
                  </label>
                )}
                <div className="hw-note">
                  {locale === "es" ? (
                    <>Lanza este arnés como servicio independiente con <code>loors-cli up mi-arnes.loors.json</code> o varios juntos con <code>loors-cli daemon --dir ./arneses</code>.</>
                  ) : (
                    <>Run this harness as a standalone service with <code>loors-cli up harness.loors.json</code> or multiple together via <code>loors-cli daemon --dir ./harnesses</code>.</>
                  )}
                </div>
              </details>
            </>
          );
        })()}

        {node.data.kind === "local_model" && (
          <>
            <div className="field">
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <span>{L("Model for this harness", "Modelo de este arnés")}</span>
                <span className="runtime-mini-tag">{runtimeLabel}</span>
              </div>
              <div className="u-row-6">
                {renderModelSelect(node)}
                <button
                  type="button"
                  className="btn-secondary"
                  style={{ padding: "0 9px", flexShrink: 0 }}
                  disabled={!String(cfg.modelPath ?? "").trim()}
                  title={L("Model options (context, KV cache, compaction, GPU, temperature)", "Opciones del modelo (contexto, KV cache, compactación, GPU, temperatura)")}
                  onClick={() => openTuningModal(String(cfg.modelPath ?? ""))}
                >
                  <Settings size={14} />
                </button>
              </div>
            </div>

            {fieldWarning("modelPath", "Select a local GGUF or API model.")}
            <div className="hw-note">
              {locale === "es"
                ? "El tamaño de contexto, KV Cache, capas GPU, temperatura y umbral de compactación se gestionan desde el botón de opciones (⚙) junto al modelo."
                : "Context size, KV cache, GPU layers, temperature, and compaction threshold are managed via the settings gear next to the model."}
            </div>
          </>
        )}

        {node.data.kind === "skill" && (
          <>
            <label className="field">
              <span>{L("Load mode", "Modo de carga")}</span>
              <select
                value={String(cfg.mode ?? "inject")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="inject">
                  Inyectar en system prompt (siempre activa)
                </option>
                <option value="on_demand">
                  Bajo demanda (expone tool load_skill — ahorra contexto)
                </option>
              </select>
            </label>
            <label className="field">
              <span>{L("Path to SKILL.md (optional if using inline)", "Ruta a SKILL.md (opcional si usas inline)")}</span>
              <input
                type="text"
                placeholder="Ej: .loors/skills/android-tdd/SKILL.md"
                value={String(cfg.skillPath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { skillPath: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              onClick={handleScanSkills}
            >
              <Sparkles size={14} />
              <span>Detectar Skills (global y workspace)</span>
            </button>
            {discoveredSkills !== null && (
              <div className="scanned-models">
                {discoveredSkills.length === 0 ? (
                  <div className="hw-note">
                    No se encontraron SKILL.md en{" "}
                    <code>%LOCALAPPDATA%/loors/skills</code> ni en{" "}
                    <code>.loors/skills</code>, <code>.agents/skills</code> o{" "}
                    <code>.claude/skills</code>.
                  </div>
                ) : (
                  discoveredSkills.map((sk) => (
                    <button
                      key={sk.path}
                      type="button"
                      className="model-pick"
                      onClick={() => {
                        updateNodeTitle(node.id, `Skill: ${sk.name}`);
                        updateNodeConfig(node.id, {
                          skillPath: sk.path,
                          description: sk.description,
                        });
                      }}
                    >
                      <span className="model-pick-name">{sk.name}</span>
                      <span className="model-pick-size">{sk.source}</span>
                    </button>
                  ))
                )}
              </div>
            )}
            <label className="field">
              <span>{L("Inline instructions (if not using a SKILL.md file)", "Instrucciones inline (si no usas archivo SKILL.md)")}</span>
              <textarea
                rows={5}
                placeholder={L("Write rules, conventions, or step-by-step instructions...", "Escribe reglas, convenciones o pasos paso a paso...")}
                value={String(cfg.inlineInstructions ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    inlineInstructions: e.target.value,
                  })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "mcp_server" && (
          <>
            <div className="field">
              <span>{L("Quick MCP presets", "Presets rápidos de MCP")}</span>
              <div className="tool-chips">
                {Object.entries(MCP_PRESETS).map(([label, preset]) => (
                  <button
                    key={label}
                    type="button"
                    className="btn-mini"
                    onClick={() => {
                      updateNodeTitle(node.id, `MCP: ${label}`);
                      updateNodeConfig(node.id, preset);
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            <label className="field">
              <span>{L("Server name (prefix mcp__name__)", "Nombre del servidor (prefijo mcp__nombre__)")}</span>
              <input
                type="text"
                value={String(cfg.serverName ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { serverName: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Command (stdio)", "Comando (stdio)")}</span>
              <input
                type="text"
                placeholder={L("npx / uvx / node / binary", "npx / uvx / node / binario")}
                value={String(cfg.command ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { command: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Arguments", "Argumentos")}</span>
              <input
                type="text"
                placeholder="-y @modelcontextprotocol/server-filesystem ."
                value={String(cfg.args ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { args: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Env JSON (use ${VAR} for secrets)", "Env JSON (usa ${VAR} para secretos)")}</span>
              <textarea
                rows={3}
                value={String(cfg.envJson ?? "{}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { envJson: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("HTTP URL (Streamable HTTP; replaces the command)", "URL HTTP (Streamable HTTP; sustituye al comando)")}</span>
              <input
                type="text"
                placeholder="https://mcp.company.internal/mcp"
                value={String(cfg.url ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { url: e.target.value })}
              />
            </label>
            {String(cfg.url ?? "").trim() !== "" && (
              <>
                <label className="field">
                  <span>{L("OAuth connection (optional)", "Conexión OAuth (opcional)")}</span>
                  <input
                    type="text"
                    value={String(cfg.connection ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("Headers JSON (use ${VAR} for credentials)", "Headers JSON (usa ${VAR} para credenciales)")}</span>
                  <textarea
                    rows={3}
                    value={String(cfg.headersJson ?? "{}")}
                    onChange={(e) => updateNodeConfig(node.id, { headersJson: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("This server is on a private network", "Este servidor está en una red privada")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.allowPrivateNetwork === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })}
                  />
                </label>
              </>
            )}
            <label className="field">
              <span>{L("Tool allowlist (optional, comma-separated)", "Allowlist de tools (opcional, separadas por coma)")}</span>
              <input
                type="text"
                placeholder={L("e.g. get_issue, add_comment (empty = all)", "Ej: get_issue, add_comment (vacío = todas)")}
                value={String(cfg.allowedTools ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { allowedTools: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              disabled={mcpTesting}
              onClick={() => handleTestMcp(cfg)}
            >
              <PlugZap size={14} />
              <span>
                {mcpTesting
                  ? L("Testing MCP connection…", "Probando conexión MCP…")
                  : L("Test MCP & list tools", "Probar MCP y listar tools")}
              </span>
            </button>
            {mcpError && <div className="hw-error">{mcpError}</div>}
            {mcpTools !== null && (
              <div className="scanned-models">
                <div className="hw-note">
                  {locale === "es"
                    ? `${mcpTools.length} herramienta(s) descubierta(s):`
                    : `${mcpTools.length} tool(s) discovered:`}
                </div>
                {mcpTools.map((t) => (
                  <div key={t.name} className="installed-item">
                    <div className="installed-meta">
                      <div className="installed-name">{t.name}</div>
                      <div className="installed-path">{t.description}</div>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </>
        )}

        {node.data.kind === "agent" && (() => {
          return (
          <>
            <div className="field">
              <span>{L("Add resources", "Añadir recursos")}</span>
              <div className="tool-chips">
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "skill")}
                >
                  <Plus size={12} /> Skill
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "mcp_server")}
                >
                  <Plus size={12} /> MCP
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => attachResourceToNode(node.id, "knowledge_rag")}
                >
                  <Plus size={12} /> RAG
                </button>
              </div>
            </div>
            <label className="field">
              <span>System Prompt</span>
              <textarea
                rows={5}
                value={String(cfg.systemPrompt ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { systemPrompt: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    systemPrompt: `${String(cfg.systemPrompt ?? "")} ${tok}`.trim(),
                  })
                }
              />
            </label>
            <div className="field">
              <span>{locale === "es" ? "Presets de herramientas" : "Tool presets"}</span>
              <div className="tool-chips">
                {Object.entries(TOOL_PRESETS).map(([presetName, presetTools]) => (
                  <button
                    key={presetName}
                    type="button"
                    className="btn-mini"
                    onClick={() =>
                      updateNodeConfig(node.id, { tools: presetTools })
                    }
                  >
                    {presetName}
                  </button>
                ))}
              </div>
            </div>
            <div className="field">
              <span>{locale === "es" ? "Herramientas habilitadas" : "Enabled tools"}</span>
              <div className="tool-groups">
                {TOOL_GROUPS.map((group) => (
                  <div key={group.titleEn} className="tool-group">
                    <div className="tool-group-title">
                      {locale === "es" ? group.titleEs : group.titleEn}
                    </div>
                    <div className="tool-chips">
                      {group.tools.map((tool) => {
                        const active =
                          Array.isArray(cfg.tools) &&
                          cfg.tools.includes(tool.id);
                        return (
                          <button
                            key={tool.id}
                            type="button"
                            className={`chip ${active ? "active" : ""}`}
                            onClick={() => toggleTool(tool.id)}
                          >
                            {tool.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ))}
              </div>
            </div>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Imagen a inspeccionar (opcional, VLM)"
                  : "Image to inspect (optional, VLM)"}
              </span>
              <input
                type="text"
                placeholder={locale === "es" ? "Ej: .loors/screenshot.png" : "e.g. .loors/screenshot.png"}
                value={String(cfg.imagePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { imagePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Max tool steps per iteration (0 = Auto)", "Max tool steps por iteración (0 = Auto, el LLM decide)")}</span>
              <div className="u-row-6 u-items-center">
                <input
                  type="number"
                  min="0"
                  max="200"
                  className="u-flex-1"
                  value={Number(cfg.maxSteps ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxSteps: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 0 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 0 })}
                >
                  Auto
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 12 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 12 })}
                >
                  12
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxSteps ?? 0) === 25 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxSteps: 25 })}
                >
                  25
                </button>
              </div>
            </label>
            <label className="field">
              <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
              <select
                value={String(cfg.reasoningEffort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { reasoningEffort: e.target.value })
                }
              >
                <option value="">{locale === "es" ? "Auto (por defecto del modelo)" : "Auto (model default)"}</option>
                <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                <option value="low">{locale === "es" ? "Bajo (Low)" : "Low"}</option>
                <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
              </select>
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
          );
        })()}

        {node.data.kind === "shell" && (
          <>
            <label className="field">
              <span>{L("Command", "Comando")}</span>
              <input
                type="text"
                value={String(cfg.command ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { command: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>Docker Image (Sandbox opcional)</span>
              <input
                type="text"
                placeholder={L("Empty = local host · e.g. ubuntu:24.04 or rust:1.85", "Vacío = host local · Ej.: ubuntu:24.04 o rust:1.85")}
                value={String(cfg.dockerImage ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { dockerImage: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>Timeout (segundos)</span>
              <input
                type="number"
                min="5"
                value={Number(cfg.timeoutSec ?? 120)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    timeoutSec: Number(e.target.value),
                  })
                }
              />
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
        )}

        {node.data.kind === "condition" && (
          <>
          <div className="field">
            <span>{locale === "es" ? "Expresión condicional" : "Condition expression"}</span>
            <input
              type="text"
              placeholder="exit_code == 0"
              value={String(cfg.expression ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { expression: e.target.value })
              }
            />
            <div className="tool-chips" style={{ marginTop: 4 }}>
              {[
                { label: "exit_code == 0", expr: "exit_code == 0" },
                { label: "exit_code != 0", expr: "exit_code != 0" },
                { label: "contains:PASS", expr: "contains:PASS" },
                { label: "iteration < 5", expr: "iteration < 5" },
              ].map((p) => (
                <button
                  key={p.expr}
                  type="button"
                  className={`btn-mini ${String(cfg.expression ?? "").trim() === p.expr ? "active-select" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { expression: p.expr })}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>
          {branches}
          </>
        )}

        {node.data.kind === "loop_guard" && (
          <>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Máximo de iteraciones (0 = Continuo / Sin límite)"
                  : "Max iterations (0 = Continuous / Unlimited)"}
              </span>
              <div className="u-row-6 u-items-center">
                <input
                  type="number"
                  min="0"
                  max="10000"
                  className="u-flex-1"
                  value={Number(cfg.maxIterations ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxIterations: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxIterations ?? 0) === 0 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxIterations: 0 })}
                >
                  Continuo (∞)
                </button>
                <button
                  type="button"
                  className={`btn-mini ${Number(cfg.maxIterations ?? 0) === 10 ? "btn-active" : ""}`}
                  onClick={() => updateNodeConfig(node.id, { maxIterations: 10 })}
                >
                  10
                </button>
              </div>
            </label>
            <label className="field">
              <span>
                {locale === "es"
                  ? "Plantilla de feedback al reintentar"
                  : "Retry feedback template"}
              </span>
              <textarea
                rows={4}
                value={String(cfg.feedbackTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    feedbackTemplate: e.target.value,
                  })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    feedbackTemplate: `${String(cfg.feedbackTemplate ?? "")}\n${tok}`.trim(),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Stop when scores stall (number of scores, 0 = off)", "Parar si las puntuaciones se estancan (nº de puntuaciones, 0 = no)")}</span>
              <input type="number" min={0} max={1000} value={Number(cfg.stagnationWindow ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { stagnationWindow: Math.max(0, Number(e.target.value)) })} />
              <small>{L("Compares the last scores written by Verifiers with the best before them. Wire the 'stalled' port to a Human Gate or an Output; with nothing wired the run ends.", "Compara las últimas puntuaciones de los Verifiers con la mejor anterior. Conecta el puerto 'stalled' a un Human Gate o un Output; sin conectar, el run termina.")}</small>
            </label>
            {Number(cfg.stagnationWindow ?? 0) > 0 && (
              <label className="field">
                <span>{L("Improvement that counts", "Mejora mínima que cuenta")}</span>
                <input type="number" step="0.01" min={0} value={Number(cfg.minImprovement ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { minImprovement: Math.max(0, Number(e.target.value)) })} />
              </label>
            )}
          </>
        )}

        {node.data.kind === "git_checkpoint" && (
          <>
            <label className="field">
              <span>{L("Git Checkpoint mode", "Modo de Git Checkpoint")}</span>
              <select
                value={String(cfg.mode ?? "diff")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="diff">Capturar git diff ({"{{git_diff}}"})</option>
                <option value="snapshot">Crear snapshot seguro (git stash create)</option>
                <option value="rollback">Rollback de cambios no confirmados</option>
                <option value="delivery_branch">{L("Create delivery branch and worktree", "Crear rama y worktree de entrega")}</option>
                <option value="delivery_publish">{L("Commit and push delivery", "Hacer commit y push de la entrega")}</option>
              </select>
            </label>
            {cfg.mode === "delivery_branch" && (
              <label className="field">
                <span>{L("Git remote", "Remoto de Git")}</span>
                <input
                  value={String(cfg.remote ?? "origin")}
                  onChange={(e) => updateNodeConfig(node.id, { remote: e.target.value })}
                />
              </label>
            )}
            {cfg.mode === "delivery_publish" && (
              <label className="field">
                <span>{L("Delivery branch node", "Nodo de rama de entrega")}</span>
                <select
                  value={String(cfg.branchNodeId ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { branchNodeId: e.target.value })}
                >
                  <option value="">{L("Select a node", "Selecciona un nodo")}</option>
                  {nodes
                    .filter((candidate) => candidate.data.kind === "git_checkpoint" && candidate.data.config.mode === "delivery_branch")
                    .map((candidate) => (
                      <option key={candidate.id} value={candidate.id}>{candidate.data.title}</option>
                    ))}
                </select>
              </label>
            )}
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
        )}

        {node.data.kind === "context_compactor" && (
          <>
            <label className="field">
              <span>{L("Max characters", "Máximo de caracteres")}</span>
              <input
                type="number"
                min="200"
                max="32000"
                value={Number(cfg.maxChars ?? 4000)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    maxChars: Number(e.target.value),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Compaction template", "Plantilla de compactación")}</span>
              <textarea
                rows={5}
                value={String(cfg.template ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { template: e.target.value })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "human_gate" && (
          <>
            <label className="field">
              <span>{L("Message for human reviewer", "Mensaje para el revisor humano")}</span>
              <textarea
                rows={3}
                value={String(cfg.message ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { message: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Content to preview (empty = Git diff or agent output)", "Contenido a previsualizar (vacío = Git diff o salida del agente)")}</span>
              <textarea
                rows={3}
                placeholder="{{agent_output}}"
                value={String(cfg.previewTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { previewTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    previewTemplate: `${String(cfg.previewTemplate ?? "")}\n${tok}`.trim(),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Expiration timeout in minutes (0 = no timeout)", "Caducidad en minutos (0 = sin límite de tiempo)")}</span>
              <input
                type="number"
                min={0}
                max={10080}
                value={Number(cfg.timeoutMinutes ?? 0)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { timeoutMinutes: Math.max(0, Number(e.target.value)) })
                }
              />
            </label>
            <div className="u-grid-2">
              <label className="field">
                <span>{L("Remind after (minutes, 0 = never)", "Recordar tras (minutos, 0 = nunca)")}</span>
                <input
                  type="number"
                  min={0}
                  step="any"
                  value={Number(cfg.remindAfterMinutes ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { remindAfterMinutes: Math.max(0, Number(e.target.value)) })}
                />
              </label>
              <label className="field">
                <span>{L("Escalate after (minutes, 0 = never)", "Escalar tras (minutos, 0 = nunca)")}</span>
                <input
                  type="number"
                  min={0}
                  step="any"
                  value={Number(cfg.escalateAfterMinutes ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { escalateAfterMinutes: Math.max(0, Number(e.target.value)) })}
                />
              </label>
            </div>
            <label className="field">
              <span>{L("Escalation e-mail recipients (comma-separated)", "Destinatarios del escalado por correo (separados por coma)")}</span>
              <input
                type="text"
                placeholder="boss@company.com, deputy@company.com"
                value={String(cfg.escalateEmailTo ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { escalateEmailTo: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Working hours for these times (optional, e.g. Mon-Fri 09:00-18:00)", "Horario laboral para estos plazos (opcional, ej. Mon-Fri 09:00-18:00)")}</span>
              <input
                type="text"
                placeholder="Mon-Fri 09:00-18:00"
                value={String(cfg.businessHours ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { businessHours: e.target.value })}
              />
            </label>
            {String(cfg.businessHours ?? "").trim() !== "" && (
              <div className="u-grid-2">
                <label className="field">
                  <span>{L("Time zone (IANA)", "Zona horaria (IANA)")}</span>
                  <input
                    type="text"
                    placeholder="Europe/Madrid"
                    value={String(cfg.timeZone ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { timeZone: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("Holidays (YYYY-MM-DD, comma-separated)", "Festivos (AAAA-MM-DD, separados por coma)")}</span>
                  <input
                    type="text"
                    value={String(cfg.holidays ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { holidays: e.target.value })}
                  />
                </label>
              </div>
            )}
            <label className="field">
              <span>{L("Form (JSON Schema, optional): the reviewer fills it in to approve", "Formulario (JSON Schema, opcional): el revisor lo rellena para aprobar")}</span>
              <textarea
                rows={5}
                placeholder={'{"type":"object","required":["total"],"properties":{"total":{"type":"number"}}}'}
                value={String(cfg.formSchema ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { formSchema: e.target.value })}
              />
            </label>
            {String(cfg.formSchema ?? "").trim() !== "" && (
              <label className="field">
                <span>{L("Pre-filled values (JSON, supports {{vars}})", "Valores precargados (JSON, admite {{vars}})")}</span>
                <textarea
                  rows={3}
                  placeholder={'{"total": 0}'}
                  value={String(cfg.formDefaults ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { formDefaults: e.target.value })}
                />
              </label>
            )}
            <label className="field">
              <span>{L("Four eyes: whoever started the run cannot decide", "Cuatro ojos: quien lanzó el run no puede decidir")}</span>
              <input
                type="checkbox"
                checked={cfg.fourEyes === true}
                onChange={(e) => updateNodeConfig(node.id, { fourEyes: e.target.checked })}
              />
            </label>
            <div className="hw-note">
              {L(
                "Optional: also ask on Telegram. The reviewer replies “aprobar CODE” or “rechazar CODE: reason” (approve / reject also work). Use a dedicated bot: it cannot be the same one used by a Telegram trigger.",
                "Opcional: pedir también la decisión por Telegram. El revisor responde «aprobar CÓDIGO» o «rechazar CÓDIGO: motivo» (approve / reject también valen). Usa un bot dedicado: no puede ser el mismo que use un trigger de Telegram.",
              )}
            </div>
            <label className="field">
              <span>{L("Telegram bot token (supports ${ENV_VAR})", "Token del bot de Telegram (admite ${VAR_ENTORNO})")}</span>
              <input
                type="text"
                placeholder="${TELEGRAM_GATE_BOT_TOKEN}"
                value={String(cfg.telegramBotToken ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { telegramBotToken: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Allowed chat IDs (comma-separated)", "Chat IDs permitidos (separados por comas)")}</span>
              <input
                type="text"
                placeholder="123456789"
                value={String(cfg.telegramChatId ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { telegramChatId: e.target.value })
                }
              />
            </label>
            <div className="hw-note">
              {L(
                "Optional: also ask by email. The reply must come from a listed address and its first line must be “aprobar CODE” or “rechazar CODE: reason”. The subject must not change. SMTP sends the request, IMAP reads the reply.",
                "Opcional: pedir también la decisión por correo. La respuesta debe venir de una dirección de la lista y su primera línea ser «aprobar CÓDIGO» o «rechazar CÓDIGO: motivo». El asunto no debe cambiar. SMTP envía la petición e IMAP lee la respuesta.",
              )}
            </div>
            <label className="field">
              <span>{L("Email recipients (only they can reply)", "Destinatarios del correo (solo ellos pueden responder)")}</span>
              <input
                type="text"
                placeholder="ana@empresa.com, luis@empresa.com"
                value={String(cfg.emailTo ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailTo: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("From address (empty = SMTP user)", "Remitente (vacío = usuario SMTP)")}</span>
              <input
                type="text"
                placeholder="loors@empresa.com"
                value={String(cfg.emailFrom ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailFrom: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP host", "Servidor SMTP")}</span>
              <input
                type="text"
                placeholder="smtp.empresa.com"
                value={String(cfg.emailSmtpHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP port", "Puerto SMTP")}</span>
              <input
                type="number"
                min={1}
                max={65535}
                placeholder="587"
                value={String(cfg.emailSmtpPort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpPort: e.target.value === "" ? undefined : Number(e.target.value) })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP user", "Usuario SMTP")}</span>
              <input
                type="text"
                placeholder="${GATE_SMTP_USER}"
                value={String(cfg.emailSmtpUser ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpUser: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP password (use ${ENV_VAR})", "Contraseña SMTP (usa ${VAR_ENTORNO})")}</span>
              <input
                type="text"
                placeholder="${GATE_SMTP_PASSWORD}"
                value={String(cfg.emailSmtpPassword ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpPassword: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP host (to read the reply)", "Servidor IMAP (para leer la respuesta)")}</span>
              <input
                type="text"
                placeholder="imap.empresa.com"
                value={String(cfg.emailImapHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP port", "Puerto IMAP")}</span>
              <input
                type="number"
                min={1}
                max={65535}
                placeholder="993"
                value={String(cfg.emailImapPort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapPort: e.target.value === "" ? undefined : Number(e.target.value) })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP user (empty = SMTP user)", "Usuario IMAP (vacío = usuario SMTP)")}</span>
              <input
                type="text"
                placeholder=""
                value={String(cfg.emailImapUser ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapUser: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP password (empty = SMTP password)", "Contraseña IMAP (vacía = contraseña SMTP)")}</span>
              <input
                type="text"
                placeholder=""
                value={String(cfg.emailImapPassword ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapPassword: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Include a content preview in the message (Telegram / email)", "Incluir vista previa del contenido en el mensaje (Telegram / correo)")}</span>
              <input
                type="checkbox"
                checked={Boolean(cfg.includeDiffInMessage ?? false)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { includeDiffInMessage: e.target.checked })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "knowledge_rag" && (
          <>
            <label className="field">
              <span>{L("Knowledge mode", "Modo de conocimiento")}</span>
              <select
                value={cfg.mode === "semantic" ? "rag" : String(cfg.mode ?? "hybrid")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="hybrid">{L("Hybrid — Knowledge Tree + BM25 / Vector RRF", "Híbrido — Árbol + RAG BM25 / Vectorial RRF")}</option>
                <option value="tree">{L("Knowledge Tree only (compact Repo Map)", "Solo Árbol de Conocimiento (Repo Map compacto)")}</option>
                <option value="rag">{L("Relevant excerpts only (optional embeddings)", "Solo fragmentos relevantes (embeddings opcionales)")}</option>
                <option value="external">{L("Company search service (Meilisearch, Qdrant, OpenSearch)", "Servicio de búsqueda de la empresa (Meilisearch, Qdrant, OpenSearch)")}</option>
              </select>
            </label>
            {cfg.mode === "external" && (
              <label className="field">
                <span>{L("Collection (declared by the administrator)", "Colección (la declara el administrador)")}</span>
                <input
                  type="text"
                  placeholder="policies"
                  value={String(cfg.collection ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { collection: e.target.value })}
                />
                <small>{L("Defined in rag-collections.json in the data folder; only people it lists can query it. The query template, top results and max characters below apply; the local settings do not.", "Se define en rag-collections.json de la carpeta de datos; solo la consultan las personas que figuran en ella. Valen la plantilla de consulta, los resultados y los caracteres máximos de abajo; los ajustes locales no.")}</small>
              </label>
            )}
            <label className="field">
              <span>{L("Embedding model (optional, for dense vector RRF)", "Modelo de Embeddings (opcional, para vectores densos)")}</span>
              <select
                value={String(cfg.embeddingModel ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { embeddingModel: e.target.value })
                }
              >
                <option value="">{L("None — Local BM25 + Fuzzy N-Gram (zero setup)", "Ninguno — BM25 + N-Gramas local (sin modelo extra)")}</option>
                {cloudProviders
                  .filter((p) => p.enabled && p.kind !== "anthropic" && p.models.length > 0)
                  .map((p) => (
                    <optgroup key={p.id} label={`API · ${p.name}`}>
                      {p.models.map((mid) => {
                        const uri = `cloud::${p.id}::${mid}`;
                        return (
                          <option key={uri} value={uri}>
                            {mid} ({p.name.split(" ")[0]})
                          </option>
                        );
                      })}
                    </optgroup>
                  ))}
                {(scannedModels ?? []).map((m) => (
                  <option key={m.path} value={m.path}>
                    {m.name} ({(m.size_mb / 1024).toFixed(1)} GB)
                  </option>
                ))}
                {String(cfg.embeddingModel ?? "").trim() &&
                  !(scannedModels ?? []).some((m) => m.path === String(cfg.embeddingModel ?? "")) &&
                  !cloudProviders.some((p) =>
                    p.enabled && p.models.some((mid) => `cloud::${p.id}::${mid}` === String(cfg.embeddingModel ?? ""))
                  ) && (
                    <option value={String(cfg.embeddingModel ?? "")}>
                      {String(cfg.embeddingModel ?? "")}
                    </option>
                  )}
              </select>
              <input
                type="text"
                style={{ marginTop: 4 }}
                placeholder={L("Or type embedding ID: cloud::openai::text-embedding-3-small", "O escribe ID directo: cloud::openai::text-embedding-3-small")}
                value={String(cfg.embeddingModel ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { embeddingModel: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Subfolder to index (optional)", "Subcarpeta a indexar (opcional)")}</span>
              <input
                type="text"
                placeholder={L("Empty = full workspace | e.g. docs or src/core", "Vacío = todo el workspace | Ej: docs o src/core")}
                value={String(cfg.subpath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { subpath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("RAG query (for RAG / Hybrid mode)", "Consulta RAG (para modo RAG / Híbrido)")}</span>
              <textarea
                rows={3}
                value={String(cfg.queryTemplate ?? "{{current_prompt}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { queryTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    queryTemplate: `${String(cfg.queryTemplate ?? "")} ${tok}`.trim(),
                  })
                }
              />
            </label>
            <div style={{ display: "flex", gap: 8 }}>
              <label className="field u-flex-1">
                <span>{L("Top-K chunks", "Top-K fragmentos")}</span>
                <input
                  type="number"
                  min="1"
                  max="20"
                  value={Number(cfg.topK ?? 5)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { topK: Number(e.target.value) })
                  }
                />
              </label>
              <label className="field u-flex-1">
                <span>{L("Budget (chars)", "Presupuesto (chars)")}</span>
                <input
                  type="number"
                  min="500"
                  max="32000"
                  step="500"
                  value={Number(cfg.maxChars ?? 6000)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { maxChars: Number(e.target.value) })
                  }
                />
              </label>
            </div>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            <label className="check-inline">
              <input
                type="checkbox"
                checked={cfg.inlineExec === true}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inlineExec: e.target.checked })
                }
              />
              <span>{L("Use as inline step (show exec ports)", "Usar como paso en línea (mostrar puertos exec)")}</span>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Úsalo en línea (<code>exec → exec</code>) para rellenar{" "}
                  <code>{"{{rag_context}}"}</code> o conéctalo al puerto{" "}
                  <code>knowledge</code> de un Agent para darle las herramientas{" "}
                  <code>search_knowledge</code> y <code>knowledge_tree</code> bajo demanda.
                </>
              ) : (
                <>
                  Use inline (<code>exec → exec</code>) to populate{" "}
                  <code>{"{{rag_context}}"}</code>, or connect it to an Agent&apos;s{" "}
                  <code>knowledge</code> port to provide on-demand{" "}
                  <code>search_knowledge</code> and <code>knowledge_tree</code> tools.
                </>
              )}
            </div>
          </>
        )}

        {node.data.kind === "memory_file" && (
          <>
            <label className="field">
              <span>{L("Mode", "Modo")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="read">{L("Read file into {{memory}}", "Leer archivo en {{memory}}")}</option>
                <option value="append">{L("Append entry (append)", "Añadir entrada (append)")}</option>
                <option value="write">{L("Overwrite file (write)", "Sobrescribir archivo (write)")}</option>
              </select>
            </label>
            <label className="field">
              <span>{L("Relative path in workspace", "Ruta relativa en el workspace")}</span>
              <input
                type="text"
                value={String(cfg.filePath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { filePath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Template (for append / write)", "Plantilla (para append / write)")}</span>
              <textarea
                rows={4}
                value={String(cfg.template ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { template: e.target.value })
                }
              />
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
        )}

        {node.data.kind === "llm_judge" && (
          <>
            <label className="field">
              <span>{L("Review criteria", "Criterios de revisión")}</span>
              <textarea
                rows={4}
                value={String(cfg.rubric ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { rubric: e.target.value })
                }
              />
            </label>
            {branches}
            <details key={node.id} className="inspector-disclosure">
              <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
              <div className="inspector-advanced-fields">
                <label className="field">
                  <span>{L("Only accept pass or fail", "Aceptar únicamente pass o fail")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.strictVerdict !== false}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { strictVerdict: e.target.checked })
                    }
                  />
                </label>
                <label className="field">
                  <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
                  <select
                    value={String(cfg.reasoningEffort ?? "low")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { reasoningEffort: e.target.value })
                    }
                  >
                    <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                    <option value="low">{locale === "es" ? "Bajo (Low · recomendado)" : "Low (recommended)"}</option>
                    <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                    <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
                  </select>
                </label>
                <label className="field">
                  <span>Contexto enviado al Judge</span>
                  <textarea
                    rows={4}
                    value={String(cfg.inputTemplate ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { inputTemplate: e.target.value })
                    }
                  />
                  <VarInserter
                    onInsert={(tok) =>
                      updateNodeConfig(node.id, {
                        inputTemplate: `${String(cfg.inputTemplate ?? "")}\n${tok}`.trim(),
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>Imagen / Screenshot a evaluar (opcional, VLM)</span>
                  <input
                    type="text"
                    placeholder="Ej: .loors/screenshot.png"
                    value={String(cfg.imagePath ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { imagePath: e.target.value })
                    }
                  />
                </label>
              </div>
            </details>
          </>
        )}

        {node.data.kind === "llm_dispatcher" && (() => {
          const routes = getDispatcherRoutes(cfg);
          const updateRoutes = (next: DispatcherRouteSpec[]) =>
            updateNodeConfig(node.id, { routes: next });
          return (
            <>
              <label className="field">
                <span>{L("Classification instructions", "Instrucciones de clasificación")}</span>
                <textarea
                  rows={3}
                  value={String(cfg.instructions ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { instructions: e.target.value })}
                />
              </label>

              <div className="swarm-worker-section-head">
                <h3>{L("Output routes", "Rutas de salida")} <span>{routes.length}</span></h3>
                <button
                  type="button"
                  className="btn-secondary"
                  onClick={() => {
                    let idx = routes.length + 1;
                    while (routes.some((r) => r.id === `route_${idx}`)) idx += 1;
                    updateRoutes([
                      ...routes,
                      { id: `route_${idx}`, label: `Ruta ${idx}`, description: "" },
                    ]);
                  }}
                >
                  <Plus size={14} /> {L("Add route", "Añadir ruta")}
                </button>
              </div>

              {routes.map((route, index) => (
                <div key={`${route.id}-${index}`} className="swarm-worker-card" style={{ padding: 10 }}>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr auto", gap: 6, alignItems: "end" }}>
                    <label className="field">
                      <span>{L("Port ID", "ID Puerto")}</span>
                      <input
                        type="text"
                        defaultValue={route.id}
                        onBlur={(e) => {
                          const nextId = sanitizeRouteId(e.target.value, route.id);
                          if (nextId === route.id || routes.some((r) => r.id === nextId)) {
                            e.target.value = route.id;
                            return;
                          }
                          updateNodeConfig(node.id, { routes: routes.map((r, i) => i === index ? { ...r, id: nextId } : r) }, { from: route.id, to: nextId });
                        }}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Label", "Etiqueta")}</span>
                      <input
                        type="text"
                        value={route.label}
                        onChange={(e) =>
                          updateRoutes(routes.map((r, i) => (i === index ? { ...r, label: e.target.value } : r)))
                        }
                      />
                    </label>
                    {routes.length > 1 && (
                      <button
                        type="button"
                        className="btn-secondary"
                        style={{ padding: "6px 8px" }}
                        title={L("Remove route", "Eliminar ruta")}
                        onClick={() => updateRoutes(routes.filter((_, i) => i !== index))}
                      >
                        <Trash2 size={14} />
                      </button>
                    )}
                  </div>
                  <label className="field" style={{ marginTop: 6 }}>
                    <span>{L("When to pick this route", "Criterio para elegir esta ruta")}</span>
                    <textarea
                      rows={2}
                      placeholder={L("e.g. Billing complaints, refunds, invoices", "Ej: Quejas de facturación, cobros o reembolsos")}
                      value={route.description}
                      onChange={(e) =>
                        updateRoutes(routes.map((r, i) => (i === index ? { ...r, description: e.target.value } : r)))
                      }
                    />
                  </label>
                </div>
              ))}

              {branches}

              <details key={node.id} className="inspector-disclosure">
                <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
                <div className="inspector-advanced-fields">
                  <label className="field">
                    <span>{locale === "es" ? "Thinking / Esfuerzo" : "Thinking / Reasoning Effort"}</span>
                    <select
                      value={String(cfg.reasoningEffort ?? "low")}
                      onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                    >
                      <option value="off">{locale === "es" ? "Off (sin thinking, rápido)" : "Off (no thinking, fast)"}</option>
                      <option value="low">{locale === "es" ? "Bajo (Low · recomendado)" : "Low (recommended)"}</option>
                      <option value="medium">{locale === "es" ? "Medio (Medium)" : "Medium"}</option>
                      <option value="high">{locale === "es" ? "Alto (High)" : "High"}</option>
                    </select>
                  </label>
                  <label className="field">
                    <span>{L("Input context template", "Contexto enviado al Dispatcher")}</span>
                    <textarea
                      rows={3}
                      value={String(cfg.inputTemplate ?? "{{current_prompt}}")}
                      onChange={(e) => updateNodeConfig(node.id, { inputTemplate: e.target.value })}
                    />
                    <VarInserter
                      onInsert={(tok) =>
                        updateNodeConfig(node.id, {
                          inputTemplate: `${String(cfg.inputTemplate ?? "")}\n${tok}`.trim(),
                        })
                      }
                    />
                  </label>
                </div>
              </details>
            </>
          );
        })()}

        {node.data.kind === "email" && (() => {
          const action = String(cfg.action ?? "send");
          return (
            <>
              <label className="field">
                <span>{L("Email action", "Acción de correo")}</span>
                <select
                  value={action}
                  onChange={(e) => updateNodeConfig(node.id, { action: e.target.value })}
                >
                  <option value="fetch">{L("Fetch incoming emails + attachments (IMAP)", "Leer correos + adjuntos (IMAP)")}</option>
                  <option value="send">{L("Send email (SMTP)", "Enviar correo (SMTP)")}</option>
                  <option value="draft">{L("Save draft (IMAP Drafts / .eml)", "Guardar borrador (IMAP Drafts / .eml)")}</option>
                </select>
              </label>

              {(action === "fetch" || action === "draft") && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{action === "draft" ? L("IMAP Host (optional if .eml only)", "Servidor IMAP (opcional si solo .eml)") : L("IMAP Host", "Servidor IMAP")}</span>
                      <input
                        type="text"
                        placeholder="imap.gmail.com"
                        value={String(cfg.imapHost ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapHost: e.target.value })}
                      />
                      {fieldWarning("imapHost", "Enter IMAP host or .eml path.")}
                    </label>
                    <label className="field">
                      <span>{L("Port", "Puerto")}</span>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={Number(cfg.imapPort ?? 993)}
                        onChange={(e) => updateNodeConfig(node.id, { imapPort: Number(e.target.value) })}
                      />
                    </label>
                  </div>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("IMAP User", "Usuario IMAP")}</span>
                      <input
                        type="text"
                        placeholder="buzon@empresa.com"
                        value={String(cfg.imapUser ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapUser: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("IMAP Password", "Contraseña IMAP")}</span>
                      <input
                        type="password"
                        placeholder="${IMAP_PASSWORD}"
                        value={String(cfg.imapPassword ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapPassword: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("OAuth connection (replaces the password)", "Conexión OAuth (sustituye a la contraseña)")}</span>
                      <input
                        type="text"
                        placeholder="ms365-mail"
                        value={String(cfg.connection ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
                      />
                    </label>
                  </div>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.imapTls !== false}
                      onChange={(e) => updateNodeConfig(node.id, { imapTls: e.target.checked })}
                    />
                    <span>{L("Use IMAP TLS", "Usar TLS en IMAP")}</span>
                  </label>
                </>
              )}

              {action === "fetch" && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{L("Mailbox", "Carpeta")}</span>
                      <input
                        type="text"
                        value={String(cfg.mailbox ?? "INBOX")}
                        onChange={(e) => updateNodeConfig(node.id, { mailbox: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Search", "Filtro")}</span>
                      <input
                        type="text"
                        value={String(cfg.searchQuery ?? "UNSEEN")}
                        onChange={(e) => updateNodeConfig(node.id, { searchQuery: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Max", "Máx.")}</span>
                      <input
                        type="number"
                        min={1}
                        max={50}
                        value={Number(cfg.maxMessages ?? 10)}
                        onChange={(e) => updateNodeConfig(node.id, { maxMessages: Math.max(1, Number(e.target.value)) })}
                      />
                    </label>
                  </div>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.markSeen === true}
                      onChange={(e) => updateNodeConfig(node.id, { markSeen: e.target.checked })}
                    />
                    <span>{L("Mark fetched emails as read", "Marcar correos leídos como vistos")}</span>
                  </label>
                  <div className="hw-note">
                    {L(
                      "Saves attachments to .loors/email/ and exposes JSON messages in {{email_output}} plus {{email_from}}, {{email_subject}}, {{email_message_id}}, {{email_attachments}}.",
                      "Guarda adjuntos en .loors/email/ y expone los mensajes JSON en {{email_output}}, además de {{email_from}}, {{email_subject}}, {{email_message_id}} y {{email_attachments}}."
                    )}
                  </div>
                </>
              )}

              {action === "send" && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{L("SMTP Host", "Servidor SMTP")}</span>
                      <input
                        type="text"
                        placeholder="smtp.gmail.com"
                        value={String(cfg.smtpHost ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpHost: e.target.value })}
                      />
                      {fieldWarning("smtpHost", "Enter the SMTP server host.")}
                    </label>
                    <label className="field">
                      <span>{L("Port", "Puerto")}</span>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={Number(cfg.smtpPort ?? 587)}
                        onChange={(e) => updateNodeConfig(node.id, { smtpPort: Number(e.target.value) })}
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("SMTP TLS Mode", "Modo TLS SMTP")}</span>
                    <select
                      value={String(cfg.smtpTlsMode ?? "starttls")}
                      onChange={(e) => updateNodeConfig(node.id, { smtpTlsMode: e.target.value })}
                    >
                      <option value="starttls">STARTTLS (puerto 587)</option>
                      <option value="implicit">TLS implícito (puerto 465)</option>
                      <option value="none">{L("Plain (localhost only)", "Sin TLS (solo localhost)")}</option>
                    </select>
                  </label>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("SMTP User", "Usuario SMTP")}</span>
                      <input
                        type="text"
                        placeholder="rrhh@empresa.com"
                        value={String(cfg.smtpUser ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpUser: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("SMTP Password", "Contraseña SMTP")}</span>
                      <input
                        type="password"
                        placeholder="${SMTP_PASSWORD}"
                        value={String(cfg.smtpPassword ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpPassword: e.target.value })}
                      />
                    </label>
                  </div>
                </>
              )}

              {action === "draft" && (
                <div className="u-grid-2">
                  <label className="field">
                    <span>{L("IMAP Drafts Folder", "Carpeta Drafts IMAP")}</span>
                    <input
                      type="text"
                      placeholder="Drafts"
                      value={String(cfg.draftsMailbox ?? "Drafts")}
                      onChange={(e) => updateNodeConfig(node.id, { draftsMailbox: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Local .eml backup path", "Ruta .eml local (opcional)")}</span>
                    <input
                      type="text"
                      placeholder=".loors/drafts/draft-{{run_id}}.eml"
                      value={String(cfg.emlPath ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { emlPath: e.target.value })}
                    />
                  </label>
                </div>
              )}

              {(action === "send" || action === "draft") && (
                <>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("From", "Remitente (From)")}</span>
                      <input
                        type="text"
                        placeholder="soporte@empresa.com"
                        value={String(cfg.from ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { from: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("To (comma-separated)", "Para (To, comas)")}</span>
                      <input
                        type="text"
                        placeholder="{{email_from}}"
                        value={String(cfg.to ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { to: e.target.value })}
                      />
                      {fieldWarning("emailTo", "Enter at least one recipient.")}
                    </label>
                  </div>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("Subject", "Asunto")}</span>
                      <input
                        type="text"
                        placeholder="Re: {{email_subject}}"
                        value={String(cfg.subject ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { subject: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("In-Reply-To (optional)", "In-Reply-To (hilo, opcional)")}</span>
                      <input
                        type="text"
                        placeholder="{{email_message_id}}"
                        value={String(cfg.inReplyTo ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { inReplyTo: e.target.value })}
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("Body template", "Cuerpo del mensaje")}</span>
                    <textarea
                      rows={4}
                      value={String(cfg.bodyTemplate ?? "{{agent_output}}")}
                      onChange={(e) => updateNodeConfig(node.id, { bodyTemplate: e.target.value })}
                    />
                    <VarInserter
                      onInsert={(v) =>
                        updateNodeConfig(node.id, {
                          bodyTemplate: `${String(cfg.bodyTemplate ?? "")}${v}`,
                        })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("Attachments (paths or JSON array, optional)", "Adjuntos (rutas o array JSON, opcional)")}</span>
                    <input
                      type="text"
                      placeholder="{{node:pdf}}"
                      value={String(cfg.attachmentsTemplate ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { attachmentsTemplate: e.target.value })}
                    />
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.html === true}
                      onChange={(e) => updateNodeConfig(node.id, { html: e.target.checked })}
                    />
                    <span>{L("Send as HTML", "Enviar como HTML")}</span>
                  </label>
                </>
              )}
            </>
          );
        })()}

        {node.data.kind === "database" && (
          <>
            <div className="hw-note">
              {L(
                "The SQL is static: put values in Parameters, never {{variables}} in the query. Read mode cannot modify anything; write mode must be chosen explicitly. For PostgreSQL / MySQL use a database user with only the permissions the harness needs.",
                "El SQL es fijo: pon los valores en Parámetros, nunca {{variables}} en la consulta. El modo lectura no puede modificar nada; el modo escritura hay que elegirlo explícitamente. En PostgreSQL / MySQL usa un usuario de base de datos con solo los permisos que el arnés necesita.",
              )}
            </div>
            <label className="field">
              <span>{L("Engine", "Motor")}</span>
              <select
                value={String(cfg.engine ?? "sqlite")}
                onChange={(e) => updateNodeConfig(node.id, { engine: e.target.value })}
              >
                <option value="sqlite">SQLite ({L("file in the workspace", "archivo en el workspace")})</option>
                <option value="postgres">PostgreSQL</option>
                <option value="mysql">MySQL / MariaDB</option>
                <option value="mssql">SQL Server</option>
                <option value="oracle">Oracle ({L("needs Oracle Instant Client", "requiere Oracle Instant Client")})</option>
              </select>
            </label>
            {String(cfg.engine ?? "sqlite") === "sqlite" ? (
              <label className="field">
                <span>{L("Database file (inside the workspace)", "Archivo de base de datos (dentro del workspace)")}</span>
                <input
                  type="text"
                  placeholder=".loors/db/loors.sqlite"
                  value={String(cfg.path ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
                />
              </label>
            ) : (
              <label className="field">
                <span>{L("Connection URL (use an environment variable, never the password itself)", "URL de conexión (usa una variable de entorno, nunca la contraseña en claro)")}</span>
                <input
                  type="text"
                  placeholder={
                    String(cfg.engine) === "mysql"
                      ? "${DB_URL}  →  mysql://user:pass@host:3306/db"
                      : String(cfg.engine) === "oracle"
                        ? "${DB_URL}  →  oracle://user:pass@host:1521/SERVICE"
                        : String(cfg.engine) === "mssql"
                          ? "${DB_URL}  →  mssql://user:pass@host:1433/db"
                          : "${DB_URL}  →  postgres://user:pass@host:5432/db"
                  }
                  value={String(cfg.connectionUrl ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { connectionUrl: e.target.value })}
                />
              </label>
            )}
            <label className="field">
              <span>{L("Mode", "Modo")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) => updateNodeConfig(node.id, { mode: e.target.value })}
              >
                <option value="read">{L("Read only (SELECT)", "Solo lectura (SELECT)")}</option>
                <option value="write">{L("Read and write", "Lectura y escritura")}</option>
              </select>
            </label>
            {String(cfg.mode ?? "read") === "write" && String(cfg.engine ?? "sqlite") === "sqlite" && (
              <>
                <label className="field">
                  <span>{L("Create the database if it does not exist", "Crear la base de datos si no existe")}</span>
                  <input
                    type="checkbox"
                    checked={Boolean(cfg.createIfMissing ?? false)}
                    onChange={(e) => updateNodeConfig(node.id, { createIfMissing: e.target.checked })}
                  />
                </label>
                <label className="field">
                  <span>{L("Initial schema (runs only when the file is created)", "Esquema inicial (solo se ejecuta al crear el archivo)")}</span>
                  <textarea
                    rows={4}
                    placeholder="CREATE TABLE notas (id INTEGER PRIMARY KEY, texto TEXT);"
                    value={String(cfg.schemaSql ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { schemaSql: e.target.value })}
                  />
                </label>
              </>
            )}
            <label className="field">
              <span>
                {String(cfg.engine ?? "sqlite") === "postgres"
                  ? L("SQL (one statement, use $1, $2… for values)", "SQL (una sentencia, usa $1, $2… para los valores)")
                  : String(cfg.engine ?? "sqlite") === "oracle"
                    ? L("SQL (one statement, use :1, :2… once each, in order)", "SQL (una sentencia, usa :1, :2… una vez cada uno y en orden)")
                    : String(cfg.engine ?? "sqlite") === "mssql"
                      ? L("SQL (one statement, use @P1, @P2… for values)", "SQL (una sentencia, usa @P1, @P2… para los valores)")
                      : L("SQL (one statement, use ? for values)", "SQL (una sentencia, usa ? para los valores)")}
              </span>
              <textarea
                rows={4}
                value={String(cfg.query ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { query: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L('Parameters (JSON array, supports {{variables}}; use {"type":"int","value":"{{x}}"} to convert text)', 'Parámetros (array JSON, admite {{variables}}; usa {"type":"int","value":"{{x}}"} para convertir texto)')}</span>
              <textarea
                rows={2}
                placeholder='["{{agent_output}}", 5]'
                value={String(cfg.paramsTemplate ?? "[]")}
                onChange={(e) => updateNodeConfig(node.id, { paramsTemplate: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Max rows (1–10000)", "Máximo de filas (1–10000)")}</span>
              <input
                type="number"
                min={1}
                max={10000}
                value={Number(cfg.maxRows ?? 200)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { maxRows: Math.min(10000, Math.max(1, Number(e.target.value))) })
                }
              />
            </label>
            <label className="field">
              <span>{L("Timeout in seconds", "Tiempo máximo en segundos")}</span>
              <input
                type="number"
                min={1}
                max={600}
                value={Number(cfg.timeoutSeconds ?? 30)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { timeoutSeconds: Math.min(600, Math.max(1, Number(e.target.value))) })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "http_request" && (
          <>
            <label className="field">
              <span>{L("HTTP method", "Método HTTP")}</span>
              <select
                value={String(cfg.method ?? "GET")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { method: e.target.value })
                }
              >
                <option value="GET">GET</option>
                <option value="POST">POST</option>
                <option value="PUT">PUT</option>
                <option value="PATCH">PATCH</option>
                <option value="DELETE">DELETE</option>
              </select>
            </label>
            <label className="field">
              <span>URL (soporta {"{{vars}}"} y {"${ENV_VAR}"})</span>
              <input
                type="text"
                value={String(cfg.url ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { url: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("OAuth connection (id from connections.json, optional)", "Conexión OAuth (id de connections.json, opcional)")}</span>
              <input
                type="text"
                value={String(cfg.connection ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { connection: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L('Headers JSON (use "${TOKEN}" for secrets)', 'Headers JSON (usa "${TOKEN}" para secretos)')}</span>
              <textarea
                rows={4}
                value={String(cfg.headersJson ?? "{}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { headersJson: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("JSON body (for POST/PUT/PATCH)", "Body JSON (para POST/PUT/PATCH)")}</span>
              <textarea
                rows={4}
                value={String(cfg.bodyTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { bodyTemplate: e.target.value })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "swarm" && (() => {
          const workers = Array.isArray(cfg.workers)
            ? (cfg.workers as import("../types/graph").SwarmWorkerSpec[])
            : [];
          const planningMode = String(
            cfg.planningMode ?? (workers.length > 0 ? "manual" : "auto")
          );
          const setWorkers = (next: import("../types/graph").SwarmWorkerSpec[]) =>
            updateNodeConfig(node.id, { planningMode: "manual", workers: next });

          const applyPreset = (preset: "engineering" | "research" | "security") => {
            if (preset === "engineering") {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: true,
                maxRounds: 8,
                coordinatorPrompt:
                  "Decompose the engineering objective, assign backend/frontend/qa tasks via swarm_post with @mentions, verify test results, and call swarm_finish with a concise delivery summary.",
                workers: [
                  {
                    id: "backend",
                    name: "Backend",
                    role: "API & Logic",
                    systemPrompt: "Implement backend logic and unit tests. Post concrete results to @coordinator and @qa.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "edit_file", "write_file", "run_cmd"],
                    maxSteps: 10,
                  },
                  {
                    id: "frontend",
                    name: "Frontend",
                    role: "UI & UX",
                    systemPrompt: "Implement UI components and styles cleanly. Coordinate contracts with @backend and report to @coordinator.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "edit_file", "write_file", "run_cmd"],
                    maxSteps: 10,
                  },
                  {
                    id: "qa",
                    name: "QA",
                    role: "Tests & Audit",
                    systemPrompt: "Run builds/tests, inspect git_diff, and report pass or actionable failures to @coordinator.",
                    modelPath: "",
                    tools: ["read_file", "grep_search", "run_cmd", "git_diff"],
                    maxSteps: 8,
                  },
                ],
              });
            } else if (preset === "research") {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: false,
                maxRounds: 6,
                coordinatorPrompt:
                  "Split the research topic into angles, dispatch @researcher-a and @researcher-b in parallel, have @factcheck verify claims, and call swarm_finish with the final report.",
                workers: [
                  {
                    id: "researcher-a",
                    name: "Researcher A",
                    role: "Primary Sources",
                    systemPrompt: "Gather primary sources, official docs, and data with web_search/fetch_url. Post findings to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url", "read_file"],
                    maxSteps: 8,
                  },
                  {
                    id: "researcher-b",
                    name: "Researcher B",
                    role: "Counterpoints & Context",
                    systemPrompt: "Find independent perspectives, benchmarks, and edge cases. Post findings to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url", "read_file"],
                    maxSteps: 8,
                  },
                  {
                    id: "factcheck",
                    name: "Fact-Checker",
                    role: "Verification",
                    systemPrompt: "Cross-check dates, numbers, and URLs from peers. Flag any contradiction to @coordinator.",
                    modelPath: "",
                    tools: ["web_search", "fetch_url"],
                    maxSteps: 6,
                  },
                ],
              });
            } else {
              updateNodeConfig(node.id, {
                planningMode: "manual",
                useWorktrees: false,
                maxRounds: 8,
                coordinatorPrompt:
                  "Coordinate a Red/Blue security audit: @auditor finds concrete vulnerabilities, @verifier tries to reproduce or refute each finding, then call swarm_finish with only verified issues.",
                workers: [
                  {
                    id: "auditor",
                    name: "Red Team Auditor",
                    role: "Vulnerability Discovery",
                    systemPrompt: "Audit code for real security flaws with exact file:line evidence and post candidates to @verifier and @coordinator.",
                    modelPath: "",
                    tools: ["list_files", "grep_search", "read_file", "code_symbols"],
                    maxSteps: 10,
                  },
                  {
                    id: "verifier",
                    name: "Blue Team Verifier",
                    role: "Refutation & Remediation",
                    systemPrompt: "Challenge every finding, check existing mitigations, and propose minimal fixes to @coordinator.",
                    modelPath: "",
                    tools: ["read_file", "grep_search", "run_cmd"],
                    maxSteps: 8,
                  },
                ],
              });
            }
          };

          return (
            <>
              <label className="field">
                <span>{L("Team Planning Mode", "Planificación del equipo")}</span>
                <select
                  value={planningMode}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { planningMode: e.target.value })
                  }
                >
                  <option value="auto">
                    {L(
                      "Auto (Planner decides worker count & roles from task + hardware)",
                      "Auto (El Planner decide cuántos workers y tareas según hardware)"
                    )}
                  </option>
                  <option value="manual">
                    {L(
                      "Manual (Fixed roster configured below)",
                      "Manual (Equipo fijo configurado abajo)"
                    )}
                  </option>
                </select>
              </label>

              {planningMode === "auto" && (
                <div className="hw-note">
                  {L(
                    "In Auto mode, the Coordinator analyzes your prompt and your machine's RAM/CPU/VRAM (or Cloud API) to spawn the exact workers or batch subtasks (1 to 200) on the fly, queued safely through the hardware pool.",
                    "En modo Auto, el Coordinador analiza tu tarea y la RAM/CPU/VRAM de tu PC (o Cloud API) para crear los workers o lotes de subtareas exactos sobre la marcha (de 1 a 200), encolándolos de forma segura."
                  )}
                </div>
              )}

              <div className="field">
                <span>{L("Team Presets (switches to Manual)", "Presets de equipo (pasa a Manual)")}</span>
                <div className="swarm-presets-row">
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("engineering")}>
                    {L("Engineering (3)", "Ingeniería (3)")}
                  </button>
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("research")}>
                    {L("Research (3)", "Investigación (3)")}
                  </button>
                  <button type="button" className="btn-secondary" onClick={() => applyPreset("security")}>
                    {L("Security (2)", "Seguridad (2)")}
                  </button>
                </div>
              </div>

              <label className="field">
                <span>{L("Objective Template", "Objetivo del enjambre")}</span>
                <textarea
                  rows={2}
                  value={String(cfg.objectiveTemplate ?? "{{current_prompt}}")}
                  onChange={(e) => updateNodeConfig(node.id, { objectiveTemplate: e.target.value })}
                />
              </label>

              <label className="field">
                <span>{L("Coordinator Instructions", "Instrucciones del Coordinador")}</span>
                <textarea
                  rows={3}
                  value={String(cfg.coordinatorPrompt ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { coordinatorPrompt: e.target.value })}
                />
              </label>

              <details className="inspector-disclosure">
                <summary>{L("Advanced settings", "Ajustes avanzados")}</summary>
                <div className="inspector-advanced-fields">
                  <div className="swarm-grid-2">
                    <label className="field">
                      <span>{L("Max Rounds", "Máx. rondas")}</span>
                      <input
                        type="number"
                        min={1}
                        max={30}
                        value={Number(cfg.maxRounds ?? 8)}
                        onChange={(e) =>
                          updateNodeConfig(node.id, { maxRounds: Math.max(1, Number(e.target.value) || 8) })
                        }
                      />
                    </label>
                    <label className="field">
                      <span>{L("Max Parallel (0 = Auto HW)", "Paralelo máx. (0 = Auto HW)")}</span>
                      <input
                        type="number"
                        min={0}
                        max={24}
                        value={Number(cfg.maxConcurrency ?? 0)}
                        onChange={(e) =>
                          updateNodeConfig(node.id, {
                            maxConcurrency: Math.max(0, Math.min(24, Number(e.target.value) || 0)),
                          })
                        }
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
                    <select
                      value={String(cfg.reasoningEffort ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                    >
                      <option value="">{L("Auto (model default)", "Auto (por defecto del modelo)")}</option>
                      <option value="off">{L("Off (no thinking, fast)", "Off (sin thinking, rápido)")}</option>
                      <option value="low">{L("Low", "Bajo (Low)")}</option>
                      <option value="medium">{L("Medium", "Medio (Medium)")}</option>
                      <option value="high">{L("High", "Alto (High)")}</option>
                    </select>
                  </label>

                  <label className="field">
                    <span>{L("Git Worktree Isolation", "Aislamiento con Git Worktrees")}</span>
                    <select
                      value={cfg.useWorktrees ? "true" : "false"}
                      onChange={(e) => updateNodeConfig(node.id, { useWorktrees: e.target.value === "true" })}
                    >
                      <option value="false">
                        {L("No — shared workspace (research / sequential edits)", "No — workspace compartido (investigación / edición ligera)")}
                      </option>
                      <option value="true">
                        {L("Yes — isolated worktree per worker + auto-patch", "Sí — worktree aislado por worker + parche automático")}
                      </option>
                    </select>
                  </label>
                </div>
              </details>

              {planningMode === "manual" && (
                <section className="swarm-worker-section">
                  <div className="swarm-worker-section-head">
                    <h3>{L("Workers", "Workers")} <span>{workers.length}</span></h3>
                    <button type="button" className="btn-secondary" onClick={() => {
                      let suffix = workers.length + 1;
                      while (workers.some((item) => item.id === `worker-${suffix}`)) suffix += 1;
                      setWorkers([...workers, {
                        id: `worker-${suffix}`,
                        name: `Worker ${suffix}`,
                        role: "Specialist",
                        systemPrompt: "Execute assigned tasks and report back to @coordinator.",
                        modelPath: "",
                        tools: ["read_file", "grep_search"],
                        maxSteps: 8,
                      }]);
                      setOpenWorker({ nodeId: node.id, index: workers.length });
                    }}>
                      <Plus size={14} /> {L("Add worker", "Añadir worker")}
                    </button>
                  </div>
                  <div className="swarm-workers-editor">
                    {workers.map((worker, index) => {
                      const expanded = openWorker?.nodeId === node.id && openWorker.index === index;
                      const editorId = `worker-editor-${index}`;
                      const updateWorker = (change: Partial<typeof worker>) => {
                        setWorkers(workers.map((item, i) => i === index ? { ...item, ...change } : item));
                      };
                      return (
                        <div key={index} className="swarm-worker-card">
                          <button
                            type="button"
                            className="swarm-worker-summary"
                            aria-expanded={expanded}
                            aria-controls={editorId}
                            onClick={() => setOpenWorker(expanded ? null : { nodeId: node.id, index })}
                          >
                            <span className="swarm-worker-identity">
                              <strong>{worker.role || worker.name || L("Worker", "Worker")}</strong>
                              <small>@{worker.id}</small>
                            </span>
                            <ChevronRight size={16} />
                          </button>
                          <div id={editorId} hidden={!expanded} className="swarm-worker-fields">
                            {expanded && (
                              <>
                                <div className="swarm-worker-fields-pair">
                                  <label className="field">
                                    <span>{L("Worker ID", "ID del worker")}</span>
                                    <input type="text" value={worker.id} onChange={(event) => updateWorker({ id: event.target.value })} />
                                  </label>
                                  <label className="field">
                                    <span>{L("Role", "Rol")}</span>
                                    <input type="text" value={worker.role} onChange={(event) => updateWorker({
                                      role: event.target.value, name: event.target.value || worker.id,
                                    })} />
                                  </label>
                                </div>
                                <label className="field">
                                  <span>{L("Instructions", "Instrucciones")}</span>
                                  <textarea rows={6} value={worker.systemPrompt} onChange={(event) => updateWorker({ systemPrompt: event.target.value })} />
                                </label>
                                <details className="inspector-disclosure">
                                  <summary>{L("Tools and model", "Herramientas y modelo")}</summary>
                                  <div className="inspector-advanced-fields">
                                    <WorkerTools key={node.id} tools={worker.tools ?? []} label={L("Allowed tools", "Herramientas permitidas")} onChange={(tools) => updateWorker({ tools })} />
                                    <label className="field">
                                      <span>{L("Model override", "Modelo propio")}</span>
                                      <input
                                        type="text"
                                        value={worker.modelPath ?? ""}
                                        placeholder={L("Uses the team model", "Usa el modelo del equipo")}
                                        onChange={(event) => updateWorker({ modelPath: event.target.value })}
                                      />
                                    </label>
                                  </div>
                                </details>
                                <button type="button" className="swarm-worker-remove" onClick={() => {
                                  setWorkers(workers.filter((_, i) => i !== index));
                                  setOpenWorker(null);
                                }}>
                                  <Trash2 size={14} /> {L("Remove worker", "Quitar worker")}
                                </button>
                              </>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </section>
              )}

              <div className="hw-note">
                {L(
                  "Connect a local_model or cloud model to 'model'. Outputs are published to {{swarm_output}}, {{swarm_board}}, and {{agent_output}}.",
                  "Conecta un modelo al puerto 'model'. El resultado se publica en {{swarm_output}}, {{swarm_board}} y {{agent_output}}."
                )}
              </div>
            </>
          );
        })()}

        {node.data.kind === "parallel_fanout" && (
          <>
            <label className="field">
              <span>{L("Isolation with Git worktrees", "Aislamiento con Git worktrees")}</span>
              <select
                value={cfg.useWorktrees === false ? "false" : "true"}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    useWorktrees: e.target.value === "true",
                  })
                }
              >
                <option value="true">
                  {L(
                    "Yes — create 2 isolated temporary git worktrees (Best-of-N)",
                    "Sí — crear 2 git worktrees temporales aislados (Best-of-N)"
                  )}
                </option>
                <option value="false">
                  {L(
                    "No — run both branches in the current workspace",
                    "No — ejecutar ambas ramas sobre el workspace actual"
                  )}
                </option>
              </select>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Conecta <code>branch_a</code> y <code>branch_b</code> a dos agentes
                  o estrategias distintas, y conecta <code>merged</code> a un{" "}
                  <strong>LLM Judge</strong> o <strong>Agent</strong> para elegir la
                  mejor solución.
                </>
              ) : (
                <>
                  Connect <code>branch_a</code> and <code>branch_b</code> to two
                  different agents or strategies, and connect <code>merged</code> to
                  an <strong>LLM Judge</strong> or <strong>Agent</strong> to pick the
                  best solution.
                </>
              )}
            </div>
          </>
        )}

        {node.data.kind === "subgraph" && (
          <>
            <label className="field">
              <span>{L("Sub-harness .loors.json file", "Archivo .loors.json del Sub-arnés")}</span>
              <input
                type="text"
                placeholder={L("Path to a .loors.json harness", "Ruta a un flujo .loors.json")}
                value={String(cfg.workflowPath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { workflowPath: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              onClick={handleScanWorkflows}
            >
              <FolderSearch size={14} />
              <span>{L("Choose from Library", "Elegir flujo de Biblioteca")}</span>
            </button>
            {savedWorkflows !== null && (
              <div className="scanned-models">
                {savedWorkflows.length === 0 ? (
                  <div className="hw-note">
                    {L(
                      "No saved harnesses in library yet (use Harnesses / Import → Save).",
                      "Aún no hay flujos guardados en la biblioteca (usa Flujos / Importar → Guardar)."
                    )}
                  </div>
                ) : (
                  savedWorkflows.map((wf) => (
                    <button
                      key={wf.path}
                      type="button"
                      className="model-pick"
                      onClick={() => {
                        updateNodeTitle(node.id, `Sub: ${wf.name}`);
                        updateNodeConfig(node.id, { workflowPath: wf.path });
                      }}
                    >
                      <span className="model-pick-name">{wf.name}</span>
                      <span className="model-pick-size">.loors.json</span>
                    </button>
                  ))
                )}
              </div>
            )}
            <label className="field">
              <span>{L("Prompt injected into sub-harness", "Prompt inyectado al sub-arnés")}</span>
              <textarea
                rows={3}
                value={String(cfg.inputTemplate ?? "{{current_prompt}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inputTemplate: e.target.value })
                }
              />
            </label>
          </>
        )}

        {node.data.kind === "custom" && (
          <>
            <div className="hw-note">
              Runner: <strong>{String(cfg.runner ?? "shell")}</strong>
            </div>
            {Array.isArray(cfg.customFields) &&
              (cfg.customFields as CustomFieldDef[]).map((f) => (
                <label key={f.key} className="field">
                  <span>
                    {f.label} (<code>{`{{${f.key}}}`}</code>)
                  </span>
                  {f.fieldType === "textarea" ? (
                    <textarea
                      rows={3}
                      value={String(cfg[f.key] ?? f.defaultValue ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { [f.key]: e.target.value })
                      }
                    />
                  ) : (
                    <input
                      type={f.fieldType === "number" ? "number" : "text"}
                      value={String(cfg[f.key] ?? f.defaultValue ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          [f.key]:
                            f.fieldType === "number"
                              ? Number(e.target.value)
                              : e.target.value,
                        })
                      }
                    />
                  )}
                </label>
              ))}
            {cfg.runner === "shell" && (
              <label className="field">
                <span>{L("Command template", "Plantilla de comando")}</span>
                <input
                  type="text"
                  value={String(cfg.commandTemplate ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      commandTemplate: e.target.value,
                    })
                  }
                />
              </label>
            )}
            {cfg.runner === "prompt" && (
              <>
                <label className="field">
                  <span>{L("Prompt template", "Plantilla de prompt")}</span>
                  <textarea
                    rows={4}
                    value={String(cfg.promptTemplate ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, {
                        promptTemplate: e.target.value,
                      })
                    }
                  />
                </label>
                <label className="field">
                  <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
                  <select
                    value={String(cfg.reasoningEffort ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { reasoningEffort: e.target.value })}
                  >
                    <option value="">{L("Auto (model default)", "Auto (por defecto del modelo)")}</option>
                    <option value="off">{L("Off (no thinking, fast)", "Off (sin thinking, rápido)")}</option>
                    <option value="low">{L("Low", "Bajo (Low)")}</option>
                    <option value="medium">{L("Medium", "Medio (Medium)")}</option>
                    <option value="high">{L("High", "Alto (High)")}</option>
                  </select>
                </label>
              </>
            )}
            {cfg.runner === "http" && (
              <label className="field">
                <span>URL</span>
                <input
                  type="text"
                  value={String(cfg.httpUrl ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { httpUrl: e.target.value })
                  }
                />
              </label>
            )}
          </>
        )}

        {node.data.kind === "notify" && (() => {
          const channel = String(cfg.channel ?? "telegram");
          return (
            <>
              <label className="field">
                <span>{L("Delivery channel", "Canal de envío")}</span>
                <select
                  value={channel}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { channel: e.target.value })
                  }
                >
                  <option value="telegram">Telegram Bot</option>
                  <option value="slack">Slack</option>
                  <option value="discord">Discord Webhook</option>
                  <option value="webhook">Webhook HTTP (JSON POST)</option>
                </select>
              </label>

              {channel === "slack" ? (
                <>
                  <label className="field">
                    <span>{L("Bot token (xoxb-…)", "Token del bot (xoxb-…)")}</span>
                    <input
                      type="password"
                      placeholder={L("Empty = inherit from the Slack Trigger or ${SLACK_BOT_TOKEN}", "Vacío = heredar del Trigger de Slack o ${SLACK_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { botToken: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Channel ID", "ID del canal")}</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's channel and thread", "Vacío = responder en el canal e hilo del Trigger")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { chatId: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Or incoming webhook URL", "O URL de webhook entrante")}</span>
                    <input
                      type="text"
                      placeholder="https://hooks.slack.com/services/..."
                      value={String(cfg.webhookUrl ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { webhookUrl: e.target.value })}
                    />
                  </label>
                </>
              ) : channel === "telegram" ? (
                <>
                  <label className="field">
                    <span>Bot Token</span>
                    <input
                      type="password"
                      placeholder={L("Empty = inherit from the Telegram Trigger or ${TELEGRAM_BOT_TOKEN}", "Vacío = heredar del Trigger de Telegram o ${TELEGRAM_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { botToken: e.target.value })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>Chat ID destino</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's chat", "Vacío = responder al mismo chat del Trigger")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { chatId: e.target.value })
                      }
                    />
                  </label>
                </>
              ) : (
                <label className="field">
                  <span>Webhook URL</span>
                  <input
                    type="text"
                    placeholder={
                      channel === "discord"
                        ? "https://discord.com/api/webhooks/..."
                        : "https://ejemplo.com/webhook"
                    }
                    value={String(cfg.webhookUrl ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { webhookUrl: e.target.value })
                    }
                  />
                </label>
              )}

              <label className="field">
                <span>{L("Message template", "Plantilla del mensaje")}</span>
                <textarea
                  rows={4}
                  value={String(cfg.messageTemplate ?? "{{agent_output}}")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      messageTemplate: e.target.value,
                    })
                  }
                />
              </label>
              <VarInserter
                onInsert={(v) =>
                  updateNodeConfig(node.id, {
                    messageTemplate: `${String(cfg.messageTemplate ?? "")}${v}`,
                  })
                }
              />
            </>
          );
        })()}

        {node.data.kind === "for_each" && (
          <>
            <label className="field">
              <span>{locale === "es" ? "Fuente de elementos (JSON array o líneas)" : "Items source (JSON array or lines)"}</span>
              <input
                type="text"
                value={String(cfg.itemsSource ?? "{{agent_output}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { itemsSource: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, { itemsSource: tok })
                }
              />
            </label>
            <div className="u-grid-2">
              <label className="field">
                <span>{locale === "es" ? "Modo de división" : "Split mode"}</span>
                <select
                  value={String(cfg.splitMode ?? "auto")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { splitMode: e.target.value })
                  }
                >
                  <option value="auto">Auto (JSON / lines)</option>
                  <option value="json_array">JSON Array</option>
                  <option value="lines">Lines</option>
                </select>
              </label>
              <label className="field">
                <span>{locale === "es" ? "Máx. items (0 = todos)" : "Max items (0 = all)"}</span>
                <input
                  type="number"
                  min="0"
                  max="1000"
                  value={Number(cfg.maxItems ?? 0)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      maxItems: Math.max(0, Number(e.target.value)),
                    })
                  }
                />
              </label>
            </div>
          </>
        )}

        {(createsDocument || readsDocument) && (
          <>
            <label className="field">
              <span>{readsDocument ? L("Document path", "Ruta del documento") : L("Output path", "Ruta de salida")}</span>
              <input
                value={String(cfg.path ?? "")}
                placeholder={readsDocument ? "informe.docx" : String(blueprint.defaultConfig.path)}
                onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
              />
            </label>
            {readsDocument && (
              <>
                <VarInserter onInsert={(path) => updateNodeConfig(node.id, { path })} />
                <div className="u-grid-2">
                  <label className="field">
                    <span>{L("Start page (0 = all)", "Página inicial (0 = todas)")}</span>
                    <input
                      type="number"
                      min={0}
                      value={Number(cfg.startPage ?? 0)}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { startPage: Math.max(0, Number(e.target.value)) })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("End page (0 = end)", "Página final (0 = fin)")}</span>
                    <input
                      type="number"
                      min={0}
                      value={Number(cfg.endPage ?? 0)}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { endPage: Math.max(0, Number(e.target.value)) })
                      }
                    />
                  </label>
                </div>
                <label className="field">
                  <span>{L("Render pages as images (PDF, for vision models)", "Renderizar páginas como imágenes (PDF, para modelos de visión)")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.renderPages === true}
                    onChange={(e) => updateNodeConfig(node.id, { renderPages: e.target.checked })}
                  />
                  <small>{L("The output is a JSON list of image paths. Feed it to a For Each node and use {{item}} as the image of the next model node. Needs pdftoppm (poppler-utils).", "La salida es una lista JSON de rutas de imagen. Pásala a un nodo For Each y usa {{item}} como imagen del siguiente nodo de modelo. Necesita pdftoppm (poppler-utils).")}</small>
                </label>
                {cfg.renderPages === true && (
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("Resolution (dpi, 50–300)", "Resolución (dpi, 50–300)")}</span>
                      <input
                        type="number"
                        min={50}
                        max={300}
                        value={Number(cfg.dpi ?? 150)}
                        onChange={(e) => updateNodeConfig(node.id, { dpi: Math.min(300, Math.max(50, Number(e.target.value))) })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Pages folder", "Carpeta de páginas")}</span>
                      <input
                        type="text"
                        placeholder=".loors/pages/{{run_id}}"
                        value={String(cfg.pagesDir ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { pagesDir: e.target.value })}
                      />
                    </label>
                  </div>
                )}
              </>
            )}
            {createsDocument && (
              <>
                <label className="field">
                  <span>{L("JSON source", "Fuente JSON")}</span>
                  <textarea
                    rows={4}
                    value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                    onChange={(e) => updateNodeConfig(node.id, { sourceTemplate: e.target.value })}
                  />
                </label>
                <VarInserter onInsert={(sourceTemplate) => updateNodeConfig(node.id, { sourceTemplate })} />
                <details className="inspector-disclosure">
                  <summary>{L("Input example", "Ejemplo de entrada")}</summary>
                  <pre>{JSON.stringify(createsTable
                    ? [{ id: 42, title: L("Report", "Informe") }]
                    : { title: L("Report", "Informe"), sections: [{
                      heading: L("Results", "Resultados"),
                      paragraphs: [L("Summary of the period.", "Resumen del período.")],
                      table: { headers: [L("Metric", "Métrica"), L("Value", "Valor")], rows: [["Total", "42"]] },
                    }] }, null, 2)}</pre>
                </details>
              </>
            )}
            {createsTable && (
              <label className="field">
                <span>{L("Columns in order (one key per line)", "Columnas en orden (una clave por línea)")}</span>
                <textarea
                  rows={3}
                  placeholder={L("Blank uses all keys", "Vacío para usar todas las claves")}
                  value={String(cfg.columnKeys ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { columnKeys: e.target.value })}
                />
              </label>
            )}
            {(node.data.kind === "create_word" || node.data.kind === "create_excel") && (
              <>
                <label className="field">
                  <span>{L("Template (.docx / .xlsx in the project folder)", "Plantilla (.docx / .xlsx en la carpeta del proyecto)")}</span>
                  <input
                    type="text"
                    placeholder="plantillas/factura.docx"
                    value={String(cfg.templatePath ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { templatePath: e.target.value })}
                  />
                  <small>{L("With a template, the JSON source must be an object whose values fill {{name}} placeholders. In Word, a table row with {{#each lines}} repeats per item ({{item.field}}, {{index}}). In Excel, {{total|number}} makes a number cell.", "Con plantilla, la fuente JSON debe ser un objeto cuyos valores rellenan los marcadores {{nombre}}. En Word, una fila con {{#each lineas}} se repite por elemento ({{item.campo}}, {{index}}). En Excel, {{total|number}} crea una celda numérica.")}</small>
                </label>
                <label className="field">
                  <span>{L("Allow missing values (leave them blank)", "Permitir valores que faltan (dejarlos en blanco)")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.allowMissing === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowMissing: e.target.checked })}
                  />
                </label>
              </>
            )}
          </>
        )}

        {node.data.kind === "compare_documents" && (
          <>
            <label className="field">
              <span>{L("Base document (A)", "Documento base (A)")}</span>
              <input
                type="text"
                placeholder="contratos/v1.docx"
                value={String(cfg.pathA ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { pathA: e.target.value })}
              />
              <VarInserter onInsert={(pathA) => updateNodeConfig(node.id, { pathA })} />
            </label>
            <label className="field">
              <span>{L("Revised document (B)", "Documento revisado (B)")}</span>
              <input
                type="text"
                placeholder="contratos/v2.docx"
                value={String(cfg.pathB ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { pathB: e.target.value })}
              />
              <VarInserter onInsert={(pathB) => updateNodeConfig(node.id, { pathB })} />
            </label>
            <label className="field">
              <span>{L("Context lines around changes", "Líneas de contexto alrededor de cambios")}</span>
              <input
                type="number"
                min={1}
                max={10}
                value={Number(cfg.contextLines ?? 3)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    contextLines: Math.min(10, Math.max(1, Number(e.target.value) || 3)),
                  })
                }
              />
            </label>
            <div className="hw-note">
              {L(
                `Outputs a multi-hunk redline diff with page & clause headers to {{node:${node.id}}}.`,
                `Genera un diff redline multi-bloque con páginas y cláusulas en {{node:${node.id}}}.`
              )}
            </div>
          </>
        )}

        {node.data.kind === "data_transform" && (() => {
          const fields = Array.isArray(cfg.fields) ? cfg.fields : [];
          const updateFields = (next: unknown[]) => updateNodeConfig(node.id, { fields: next });
          return (
            <>
              <label className="field">
                <span>{L("JSON source", "Fuente JSON")}</span>
                <textarea
                  rows={2}
                  value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                  onChange={(e) => updateNodeConfig(node.id, { sourceTemplate: e.target.value })}
                />
              </label>
              <VarInserter onInsert={(token) => updateNodeConfig(node.id, { sourceTemplate: token })} />
              <label className="field">
                <span>{L("Root path (JSON Pointer)", "Ruta raíz (JSON Pointer)")}</span>
                <input
                  placeholder="/results"
                  value={String(cfg.rootPointer ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { rootPointer: e.target.value })}
                />
              </label>
              <p>{L("Leave the root path blank to use the entire input. Field rules apply to each item when the selected value is a list.", "Deja la ruta raíz vacía para usar toda la entrada. Si el valor seleccionado es una lista, los campos se aplican a cada elemento.")}</p>
              {fields.map((field, index) => (
                <div key={index} style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr) auto", alignItems: "end", gap: 8 }}>
                  <label className="field">
                    <span>{L("Field path", "Ruta del campo")}</span>
                    <input
                      placeholder="/title"
                      value={String(field?.pointer ?? "")}
                      onChange={(e) => updateFields(fields.map((entry, i) =>
                        i === index ? { ...entry, pointer: e.target.value } : entry))}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Output name", "Nombre de salida")}</span>
                    <input
                      placeholder="title"
                      value={String(field?.name ?? "")}
                      onChange={(e) => updateFields(fields.map((entry, i) =>
                        i === index ? { ...entry, name: e.target.value } : entry))}
                    />
                  </label>
                  <button
                    type="button"
                    className="var-chip"
                    aria-label={L(`Remove field ${index + 1}`, `Eliminar campo ${index + 1}`)}
                    onClick={() => updateFields(fields.filter((_, i) => i !== index))}
                  >×</button>
                </div>
              ))}
              <button type="button" className="var-chip" onClick={() => updateFields([...fields, { pointer: "", name: "" }])}>
                {L("Add field", "Añadir campo")}
              </button>
            </>
          );
        })()}

        {node.data.kind === "parallel_map" && (
          <>
            <label className="field">
              <span>{L("Number of attempts (1-16)", "Número de intentos (1-16)")}</span>
              <input type="number" min={1} max={16} value={Number(cfg.count ?? 3)}
                onChange={(e) => updateNodeConfig(node.id, { count: Number(e.target.value) })} />
            </label>
            <label className="field">
              <span>{L("Variants (optional, one per line)", "Variantes (opcional, una por línea)")}</span>
              <textarea rows={3} value={String(cfg.variants ?? "")}
                placeholder={L("Prove it by induction\nSearch for a counterexample", "Demostrarlo por inducción\nBuscar un contraejemplo")}
                onChange={(e) => updateNodeConfig(node.id, { variants: e.target.value })} />
              <small>{L("With variants there is one attempt per line, and each sees its line as {{variant}}. Every attempt also sees {{branch_index}} and {{branch_total}}.", "Con variantes hay un intento por línea, y cada uno ve su línea como {{variant}}. Todos ven también {{branch_index}} y {{branch_total}}.")}</small>
            </label>
            <label className="field">
              <span>{L("Concurrency (1-8)", "Concurrencia (1-8)")}</span>
              <input type="number" min={1} max={8} value={Number(cfg.maxConcurrency ?? 2)}
                onChange={(e) => updateNodeConfig(node.id, { maxConcurrency: Number(e.target.value) })} />
              <small>{L("Attempts running at the same time. A local model usually serves one at a time, so more than 2 rarely helps.", "Intentos a la vez. Un modelo local suele atender uno cada vez, así que más de 2 rara vez ayuda.")}</small>
            </label>
            <label className="field">
              <span>{L("Model calls per attempt (0 = no limit)", "Llamadas al modelo por intento (0 = sin límite)")}</span>
              <input type="number" min={0} value={Number(cfg.branchMaxLlmCalls ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { branchMaxLlmCalls: Number(e.target.value) })} />
            </label>
            <label className="field">
              <span>{L("Seconds per attempt (0 = no limit)", "Segundos por intento (0 = sin límite)")}</span>
              <input type="number" min={0} value={Number(cfg.branchMaxSeconds ?? 0)}
                onChange={(e) => updateNodeConfig(node.id, { branchMaxSeconds: Number(e.target.value) })} />
              <small>{L("An attempt that runs out of budget ends as 'exhausted'; the others carry on.", "Un intento que agota su presupuesto termina como 'exhausted'; los demás siguen.")}</small>
            </label>
            <label className="field">
              <span>{L("Result of an attempt", "Resultado de un intento")}</span>
              <input type="text" value={String(cfg.resultTemplate ?? "{{agent_output}}")}
                onChange={(e) => updateNodeConfig(node.id, { resultTemplate: e.target.value })} />
              <small>{L("Read from the attempt's final state, e.g. {{node:Writer}}.", "Se lee del estado final del intento, p. ej. {{node:Redactor}}.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.useWorktrees === true}
                onChange={(e) => updateNodeConfig(node.id, { useWorktrees: e.target.checked })} />
              <span>{L("Give each attempt its own git worktree (the project must be a git repository; changes are only kept as a diff)", "Dar a cada intento su propio worktree de git (el proyecto debe ser un repositorio; los cambios solo se conservan como diff)")}</span>
            </label>
          </>
        )}

        {node.data.kind === "select" && (
          <>
            <label className="field">
              <span>{L("Strategy", "Estrategia")}</span>
              <select value={String(cfg.strategy ?? "best_score")} onChange={(e) => updateNodeConfig(node.id, { strategy: e.target.value })}>
                <option value="best_score">{L("Best score", "Mejor puntuación")}</option>
                <option value="first_pass">{L("First that passed", "El primero que pasó")}</option>
                <option value="merge">{L("Merge all that qualify", "Juntar todos los que cumplen")}</option>
              </select>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.requirePass !== false}
                onChange={(e) => updateNodeConfig(node.id, { requirePass: e.target.checked })} />
              <span>{L("Only attempts that passed a Verifier", "Solo intentos que pasaron un Verifier")}</span>
              <small>{L("Off: any finished attempt may be chosen (never one that cheated).", "Desactivado: puede elegirse cualquier intento terminado (nunca uno con trampa).")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.dedupe !== false}
                onChange={(e) => updateNodeConfig(node.id, { dedupe: e.target.checked })} />
              <span>{L("Ignore attempts that repeat an earlier result", "Ignorar intentos que repiten un resultado anterior")}</span>
            </label>
          </>
        )}

        {node.data.kind === "research_state" && (() => {
          const op = String(cfg.op ?? "record");
          const kind = String(cfg.kind ?? "claim");
          const field = (key: string, label: string, hint?: string, placeholder?: string) => (
            <label className="field">
              <span>{label}</span>
              <input type="text" placeholder={placeholder} value={String(cfg[key] ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { [key]: e.target.value })} />
              {hint && <small>{hint}</small>}
            </label>
          );
          return (
            <>
              <label className="field">
                <span>{L("Action", "Acción")}</span>
                <select value={op} onChange={(e) => updateNodeConfig(node.id, { op: e.target.value })}>
                  <option value="record">{L("Record an entry", "Guardar una entrada")}</option>
                  <option value="digest">{L("Read a summary", "Leer un resumen")}</option>
                  <option value="open_claims">{L("Read the open claims", "Leer las hipótesis abiertas")}</option>
                  <option value="dead_ends">{L("Read the dead ends", "Leer los callejones sin salida")}</option>
                  <option value="report">{L("Write a report (for Word / PDF)", "Generar un informe (para Word / PDF)")}</option>
                </select>
                <small>{L("What you read lands in {{custom_output}}.", "Lo que leas queda en {{custom_output}}.")}</small>
              </label>
              {op === "report" && field("title", L("Report title", "Título del informe"), L("Use it as the source of a Create Word or Create PDF node.", "Úsalo como origen de un nodo Create Word o Create PDF."), "Research report")}
              {op === "digest" && field("chars", L("Size limit (characters)", "Límite de tamaño (caracteres)"), undefined, "6000")}
              {op === "record" && (
                <>
                  <label className="field">
                    <span>{L("What to record", "Qué guardar")}</span>
                    <select value={kind} onChange={(e) => updateNodeConfig(node.id, { kind: e.target.value })}>
                      <option value="claim">{L("Claim (hypothesis)", "Hipótesis")}</option>
                      <option value="evidence">{L("Evidence", "Evidencia")}</option>
                      <option value="source">{L("Source", "Fuente")}</option>
                      <option value="dead_end">{L("Dead end", "Callejón sin salida")}</option>
                      <option value="question">{L("Open question", "Pregunta abierta")}</option>
                    </select>
                  </label>
                  {field("key", L("Key", "Clave"),
                    L("Name of the entry. With the same key a repeated run updates it; with no key every run adds a new one.", "Nombre de la entrada. Con la misma clave, repetir el run la actualiza; sin clave cada run añade una nueva."), "c1")}
                  {kind !== "source" && field("text", L("Text", "Texto"), undefined, "{{agent_output}}")}
                  {(kind === "claim" || kind === "question") && field("status", L("Status (optional)", "Estado (opcional)"),
                    kind === "claim" ? L("open, supported or refuted", "open, supported o refuted") : L("open or answered", "open o answered"))}
                  {kind === "evidence" && (
                    <>
                      {field("claim", L("Claim it is about", "Hipótesis a la que se refiere"), undefined, "c1")}
                      {field("stance", L("Stance (optional)", "Postura (opcional)"), L("supports, refutes or neutral", "supports, refutes o neutral"))}
                      {field("source", L("Source (optional)", "Fuente (opcional)"))}
                    </>
                  )}
                  {kind === "dead_end" && field("why", L("Why it was dropped", "Por qué se descartó"))}
                  {kind === "source" && (
                    <>
                      {field("url", "URL")}
                      {field("path", L("or file in the project", "o fichero del proyecto"))}
                    </>
                  )}
                </>
              )}
            </>
          );
        })()}

        {node.data.kind === "knowledge_ingest" && (
          <>
            <label className="field">
              <span>{L("Sources (one per line)", "Fuentes (una por línea)")}</span>
              <textarea rows={6} value={String(cfg.sources ?? "")} placeholder="https://arxiv.org/abs/..."
                onChange={(e) => updateNodeConfig(node.id, { sources: e.target.value })} />
              <small>{L("Web addresses or files of the project.", "Direcciones web o ficheros del proyecto.")}</small>
            </label>
            <label className="field">
              <span>{L("Save in folder", "Guardar en la carpeta")}</span>
              <input type="text" value={String(cfg.folder ?? ".loors/sources")}
                onChange={(e) => updateNodeConfig(node.id, { folder: e.target.value })} />
              <small>{L("Point a Knowledge node's sub-folder here to search it.", "Apunta aquí la subcarpeta de un nodo Knowledge para buscar en ello.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.index !== false}
                onChange={(e) => updateNodeConfig(node.id, { index: e.target.checked })} />
              <span>{L("Refresh the knowledge index afterwards", "Actualizar el índice de conocimiento después")}</span>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.allowPrivateNetwork === true}
                onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })} />
              <span>{L("Allow addresses on private networks", "Permitir direcciones de redes privadas")}</span>
            </label>
          </>
        )}

        {node.data.kind === "kernel" && (
          <>
            <label className="field">
              <span>{L("Python code", "Código Python")}</span>
              <textarea rows={8} value={String(cfg.code ?? "")} placeholder="print(len(primes))"
                onChange={(e) => updateNodeConfig(node.id, { code: e.target.value })} />
              <small>{L("Supports {{variables}}. What it prints lands in {{stdout}}.", "Admite {{variables}}. Lo que imprima queda en {{stdout}}.")}</small>
            </label>
            <label className="field">
              <span>{L("Session name", "Nombre de sesión")}</span>
              <input type="text" value={String(cfg.session ?? "default")}
                onChange={(e) => updateNodeConfig(node.id, { session: e.target.value })} />
              <small>{L("Nodes with the same name share variables.", "Los nodos con el mismo nombre comparten variables.")}</small>
            </label>
            <label className="field">
              <span>{L("Docker image", "Imagen de Docker")}</span>
              <input type="text" value={String(cfg.dockerImage ?? "")} placeholder="python:3.12-slim"
                onChange={(e) => updateNodeConfig(node.id, { dockerImage: e.target.value })} />
              <small>{L("Runs in a throwaway container with no network and the project mounted. Leave empty to run on this machine.", "Corre en un contenedor desechable sin red y con el proyecto montado. Déjalo vacío para ejecutar en esta máquina.")}</small>
            </label>
            {!String(cfg.dockerImage ?? "").trim() && (
              <label className="check-inline">
                <input type="checkbox" checked={cfg.allowHost === true}
                  onChange={(e) => updateNodeConfig(node.id, { allowHost: e.target.checked })} />
                <span>{L("Run on this machine, without isolation", "Ejecutar en esta máquina, sin aislamiento")}</span>
              </label>
            )}
            {String(cfg.dockerImage ?? "").trim() && (
              <label className="check-inline">
                <input type="checkbox" checked={cfg.network === true}
                  onChange={(e) => updateNodeConfig(node.id, { network: e.target.checked })} />
                <span>{L("Allow network access", "Permitir acceso a la red")}</span>
              </label>
            )}
            <label className="field">
              <span>{L("Time limit per run (seconds)", "Tiempo límite por ejecución (segundos)")}</span>
              <input type="number" min={1} max={3600} value={Number(cfg.timeoutSec ?? 120)}
                onChange={(e) => updateNodeConfig(node.id, { timeoutSec: Number(e.target.value) })} />
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.reset === true}
                onChange={(e) => updateNodeConfig(node.id, { reset: e.target.checked })} />
              <span>{L("Start the session afresh before running", "Reiniciar la sesión antes de ejecutar")}</span>
            </label>
          </>
        )}

        {node.data.kind === "verifier" && (() => {
          const runner = String(cfg.runner ?? "command");
          const phase = String(cfg.phase ?? "check");
          const text = (key: string, label: string, rows: number, hint?: string, placeholder?: string) => (
            <label className="field">
              <span>{label}</span>
              <textarea rows={rows} placeholder={placeholder} value={String(cfg[key] ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { [key]: e.target.value })} />
              {hint && <small>{hint}</small>}
            </label>
          );
          return (
            <>
              <label className="field">
                <span>{L("Phase", "Fase")}</span>
                <select value={phase} onChange={(e) => updateNodeConfig(node.id, { phase: e.target.value })}>
                  <option value="check">{L("Check (after the agent)", "Comprobar (después del agente)")}</option>
                  <option value="baseline">{L("Baseline (before the agent)", "Línea base (antes del agente)")}</option>
                </select>
                <small>{phase === "baseline"
                  ? L("Records what the protected files look like now. Put it before the agent; a later Check compares against it.", "Guarda cómo están ahora los ficheros protegidos. Ponlo antes del agente; una comprobación posterior los compara con esto.")
                  : L("Runs the check and gives a verdict: pass, fail or cheat.", "Ejecuta la comprobación y da un veredicto: pass, fail o cheat.")}</small>
              </label>
              {text("protectedPaths", L("Protected files or folders", "Ficheros o carpetas protegidos"), 2,
                L("One per line or comma-separated, relative to the project. If the agent changes, deletes or adds anything there, the verdict is 'cheat'.", "Uno por línea o separados por comas, relativos al proyecto. Si el agente cambia, borra o añade algo ahí, el veredicto es 'cheat'."), "tests\nspec.md")}
              {phase === "check" && (
                <>
                  <label className="field">
                    <span>{L("How to check", "Cómo comprobar")}</span>
                    <select value={runner} onChange={(e) => updateNodeConfig(node.id, { runner: e.target.value })}>
                      <option value="command">{L("Run a command", "Ejecutar un comando")}</option>
                      <option value="rerun">{L("Run it several times and compare", "Ejecutarlo varias veces y comparar")}</option>
                      <option value="citation">{L("Check that quotes are on their pages", "Comprobar que las citas están en sus páginas")}</option>
                      <option value="none">{L("Only the rules below", "Solo las reglas de abajo")}</option>
                    </select>
                  </label>
                  {(runner === "command" || runner === "rerun") && (
                    <>
                      <label className="field">
                        <span>{L("Command", "Comando")}</span>
                        <input type="text" value={String(cfg.command ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { command: e.target.value })} />
                        {fieldWarning("command", "Enter the command that checks the result.")}
                        <small>{L("Passes when it exits with 0. It may print `SCORE: 0.8` or a last JSON line {\"score\":0.8,\"diagnostics\":[...]}. Use {{verify_seed}} to vary a seed between runs.", "Pasa si termina con 0. Puede imprimir `SCORE: 0.8` o una última línea JSON {\"score\":0.8,\"diagnostics\":[...]}. Usa {{verify_seed}} para variar una semilla entre ejecuciones.")}</small>
                      </label>
                      <label className="field">
                        <span>Docker Image</span>
                        <input type="text" value={String(cfg.dockerImage ?? "")}
                          placeholder={L("Empty = local host · with an image it runs without network", "Vacío = host local · con imagen corre sin red")}
                          onChange={(e) => updateNodeConfig(node.id, { dockerImage: e.target.value })} />
                      </label>
                      <label className="field">
                        <span>{L("Minimum score (optional)", "Puntuación mínima (opcional)")}</span>
                        <input type="number" step="any" value={String(cfg.passScore ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { passScore: e.target.value === "" ? "" : Number(e.target.value) })} />
                      </label>
                    </>
                  )}
                  {runner === "rerun" && (
                    <>
                      <label className="field">
                        <span>{L("Times to run (2-10)", "Veces que se ejecuta (2-10)")}</span>
                        <input type="number" min={2} max={10} value={Number(cfg.repeat ?? 3)}
                          onChange={(e) => updateNodeConfig(node.id, { repeat: Number(e.target.value) })} />
                      </label>
                      <label className="field">
                        <span>{L("The runs must agree on", "Las ejecuciones deben coincidir en")}</span>
                        <select value={String(cfg.agree ?? "stdout")} onChange={(e) => updateNodeConfig(node.id, { agree: e.target.value })}>
                          <option value="stdout">{L("Output", "Salida")}</option>
                          <option value="score">{L("Score", "Puntuación")}</option>
                          <option value="none">{L("Nothing (all must pass)", "Nada (todas deben pasar)")}</option>
                        </select>
                      </label>
                    </>
                  )}
                  {runner === "citation" && (
                    <label className="field">
                      <span>{L("Citations (JSON list)", "Citas (lista JSON)")}</span>
                      <input type="text" value={String(cfg.citationsSource ?? "{{agent_output}}")}
                        onChange={(e) => updateNodeConfig(node.id, { citationsSource: e.target.value })} />
                      <small>{L("Each item needs a url and a quote of at least 12 characters, e.g. [{\"url\":\"https://…\",\"quote\":\"…\"}]. The page is fetched and the quote must be in it.", "Cada elemento necesita url y una cita de al menos 12 caracteres, p. ej. [{\"url\":\"https://…\",\"quote\":\"…\"}]. Se descarga la página y la cita debe estar en ella.")}</small>
                    </label>
                  )}
                  {text("forbiddenPatterns", L("Forbidden patterns (regular expressions)", "Patrones prohibidos (expresiones regulares)"), 2,
                    L("One per line. Searched in the agent's output and in the files below. A match is a 'cheat'.", "Uno por línea. Se buscan en la salida del agente y en los ficheros de abajo. Si aparece uno, es 'cheat'."), "\\bsorry\\b\nassert\\s+True")}
                  {text("scanPaths", L("Files to search for those patterns", "Ficheros donde buscar esos patrones"), 2)}
                  {text("mustContain", L("Text the output must contain", "Texto que debe contener la salida"), 2,
                    L("One per line. Missing text is a 'fail'.", "Uno por línea. Si falta, es 'fail'."))}
                  <label className="field">
                    <span>{L("What to inspect", "Qué inspeccionar")}</span>
                    <input type="text" value={String(cfg.subjectTemplate ?? "{{agent_output}}")}
                      onChange={(e) => updateNodeConfig(node.id, { subjectTemplate: e.target.value })} />
                    <VarInserter onInsert={(tok) => updateNodeConfig(node.id, { subjectTemplate: tok })} />
                  </label>
                </>
              )}
            </>
          );
        })()}

        {node.data.kind === "json_validator" && (
          <>
            <label className="field">
              <span>{locale === "es" ? "Fuente a validar" : "Source to validate"}</span>
              <input
                type="text"
                value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { sourceTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, { sourceTemplate: tok })
                }
              />
            </label>
            <label className="field">
              <span>{locale === "es" ? "Tipo JSON esperado" : "Expected JSON type"}</span>
              <select
                value={String(cfg.expectType ?? "object")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { expectType: e.target.value })
                }
              >
                <option value="object">Object {"{...}"}</option>
                <option value="array">Array {"[...]"}</option>
                <option value="any">Any valid JSON</option>
              </select>
            </label>
            <label className="field">
              <span>{locale === "es" ? "Claves obligatorias (separadas por comas)" : "Required keys (comma-separated)"}</span>
              <input
                type="text"
                placeholder="title, summary, url"
                value={String(cfg.requiredKeys ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { requiredKeys: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Value checks (JSON array)", "Comprobaciones de valores (array JSON)")}</span>
              <textarea
                rows={5}
                placeholder={'[{"field":"supplier.nif","check":"spanish_id"},{"check":"sum","fields":["base","iva"],"equals":"total"}]'}
                value={String(cfg.rules ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { rules: e.target.value })}
              />
              <small>{L("Checks: required, spanish_id, nif, nie, cif, iban, luhn, date, number, range, regex, enum, email, sum. A failed check takes the invalid port; {{judge_reason}} lists what failed.", "Comprobaciones: required, spanish_id, nif, nie, cif, iban, luhn, date, number, range, regex, enum, email, sum. Si falla alguna, sale por «invalid» y {{judge_reason}} dice cuál.")}</small>
            </label>
          </>
        )}

        {node.data.kind === "output" && (
          <label className="field">
            <span>{L("Output label", "Etiqueta de salida")}</span>
            <input
              type="text"
              value={String(cfg.label ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { label: e.target.value })
              }
            />
          </label>
        )}
        {renderPorts(L("Used by", "Usado por"), "output", consumers)}
        {hasBranches && node.data.kind !== "llm_judge" && node.data.kind !== "llm_dispatcher" && node.data.kind !== "condition" && branches}
        {renderPorts(L("Inputs", "Entradas"), "input", flowInputs)}
        {!hasBranches && renderPorts(L("Outputs", "Salidas"), "output", outputs)}
        {executionResult && (
          <details key={`execution-${node.id}`} className="inspector-disclosure inspector-execution" open={node.data.kind === "data_transform" || createsDocument || readsDocument || undefined}>
            <summary>{L("Last execution", "Última ejecución")}</summary>
            <dl>
              <dt>{L("Status", "Estado")}</dt>
              <dd>{executionResult.status === "success" ? L("Step completed", "Paso completado")
                : executionResult.status === "paused" ? L("Limit reached", "Límite alcanzado")
                : L("Interrupted", "Interrumpido")}</dd>
              <dt>{L("Run", "Ejecución")}</dt><dd><code>{executionResult.run_id}</code></dd>
              <dt>{L("Iteration", "Iteración")}</dt><dd>{executionResult.iteration}</dd>
              <dt>{L("Step in run", "Paso en la ejecución")}</dt><dd>{executionResult.step}</dd>
              {selectedPort && <>
                <dt>{L("Selected output", "Salida elegida")}</dt>
                <dd>{getPortLabel(selectedPort, locale, node.data.kind)}</dd>
              </>}
            </dl>
            {valuePort && executionResult.value_preview !== null && (
              <div className="inspector-execution-value">
                <strong>{createsDocument ? L("Output path", "Ruta de salida")
                  : readsDocument ? L("Extracted text", "Texto extraído")
                  : node.data.kind === "data_transform" ? L("Transformed JSON", "JSON transformado")
                  : getPortLabel(valuePort, locale, node.data.kind)}</strong>
                <pre>{executionResult.value_preview || L("Empty value", "Valor vacío")}</pre>
                {executionResult.value_truncated && <small>{L("Preview shortened", "Vista previa recortada")}</small>}
              </div>
            )}
          </details>
        )}
        <details key={node.id} className="inspector-disclosure">
          <summary>{L("Node guide", "Guía del nodo")}</summary>
          <p>{getNodeDescription(node.data.kind, locale)}</p>
          <p>{getNodeGuide(node.data.kind, locale)}</p>
        </details>

      </div>
    </div>
  );
}
