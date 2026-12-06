import { isLocalProjector } from "../../types/graph";
import { useReactFlow } from "@xyflow/react";
import { useEffect, useState } from "react";
import { invoke } from "../../lib/bridge";
import {
  NODE_BLUEPRINTS,
  type LoorsFlowNode,
  type CloudProviderConfig,
  type LocalModelFile,
  type McpToolInfo,
  type RuntimeStatusSnapshot,
  type SkillSummary,
} from "../../types/graph";
import { useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";



export function useInspectorState({ onStartHarness, onShowConsole, onHighlightEdge }: {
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

  return { onStartHarness, onShowConsole, onHighlightEdge, locale, getZoom, setCenter, workflowName, runStatus, L, nodes, edges, selectedNodeId, setSelectedNodeId, executionResult, updateNodeTitle, updateNodeConfig, deleteNode, duplicateNode, connect, attachResourceToNode, openTuningModal, setEditingCustomNode, setActiveModelPath, selectedBackend, openWorker, setOpenWorker, navigation, setNavigation, scannedModels, setScannedModels, cloudProviders, setCloudProviders, runtimeLabel, setRuntimeLabel, discoveredSkills, setDiscoveredSkills, mcpTools, setMcpTools, mcpTesting, setMcpTesting, mcpError, setMcpError, savedWorkflows, setSavedWorkflows, handleScanWorkflows, node, workspacePath, handleScanSkills, handleTestMcp, taskNode, modelNode, jumpToNode, renderModelSelect, followConnection };
}

export type InspectorState = ReturnType<typeof useInspectorState>;
