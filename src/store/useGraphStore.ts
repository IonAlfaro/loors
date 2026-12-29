import { create } from "zustand";
import {
  type Connection,
  type EdgeChange,
  type NodeChange,
} from "@xyflow/react";
import {
  NODE_BLUEPRINTS,
  isAuxiliaryModel,
  isDownloadInFlight,
  type LocalModelFile,
  type AppMode,
  type CustomNodeDef,
  type EngineEvent,
  type HumanGatePrompt,
  type LoorsFlowEdge,
  type LoorsFlowNode,
  type LoorsNodeKind,
  type LoorsWorkflowFile,
  type ModelDownloadEvent,
  type ModelDownloadItem,
  type ModelLoadProgressEvent,
  type NodeExecutionResult,
  type RunLogEntry,
  type RunStatus,
  type RuntimeBackendKind,
  type SwarmAgentLiveStatus,
  type SwarmBoardLiveMessage,
} from "../types/graph";
import { invoke } from "../lib/bridge";
import { getVisibleNodePorts } from "../components/nodePorts";
import type { SwarmLatestRunByTab, SwarmRunsByTab } from "./swarmRunState";
import {
  readActiveModelPath,
  writePreference,
} from "./uiPreferences";
import { createUiPreferencesSlice } from "./uiPreferencesSlice";
import { createCustomNodesSlice } from "./customNodesSlice";
import { loadCloudReview, loadInitialTabsState } from "./harnessBootState";
import { installHarnessDraftPersistence } from "./harnessPersistenceRuntime";
import type { HarnessTabState } from "./harnessRunState";
import { createHarnessRunSlice } from "./harnessRunSlice";
import { createHarnessTabsSlice } from "./harnessTabsSlice";
import { createWorkflowIoSlice } from "./workflowIoSlice";
import { createWorkflowLifecycleSlice } from "./workflowLifecycleSlice";
import { createGraphCanvasSlice } from "./graphCanvasSlice";
import { tr, type Locale } from "../translations/translate.ts";
export type { HarnessTabState } from "./harnessRunState";

const INITIAL_NODES: LoorsFlowNode[] = [
  {
    id: "input-1",
    type: "loorsNode",
    position: { x: 40, y: 180 },
    data: {
      kind: "task_input",
      title: "Task Input",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.task_input.defaultConfig },
    },
  },
  {
    id: "model-1",
    type: "loorsNode",
    position: { x: 40, y: 380 },
    data: {
      kind: "local_model",
      title: "Model",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.local_model.defaultConfig },
    },
  },
  {
    id: "agent-1",
    type: "loorsNode",
    position: { x: 340, y: 200 },
    data: {
      kind: "agent",
      title: "Agent: Coder",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.agent.defaultConfig },
    },
  },
  {
    id: "shell-1",
    type: "loorsNode",
    position: { x: 640, y: 200 },
    data: {
      kind: "shell",
      title: "Shell: Run Tests",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.shell.defaultConfig },
    },
  },
  {
    id: "cond-1",
    type: "loorsNode",
    position: { x: 920, y: 200 },
    data: {
      kind: "condition",
      title: "Tests Pass?",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.condition.defaultConfig },
    },
  },
  {
    id: "guard-1",
    type: "loorsNode",
    position: { x: 640, y: 420 },
    data: {
      kind: "loop_guard",
      title: "Loop Guard (max 5)",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.loop_guard.defaultConfig },
    },
  },
  {
    id: "out-1",
    type: "loorsNode",
    position: { x: 1200, y: 150 },
    data: {
      kind: "output",
      title: "Done",
      status: "idle",
      config: { ...NODE_BLUEPRINTS.output.defaultConfig },
    },
  },
];

const INITIAL_EDGES: LoorsFlowEdge[] = [
  {
    id: "e-in-agent",
    source: "input-1",
    sourceHandle: "exec",
    target: "agent-1",
    targetHandle: "exec",
  },
  {
    id: "e-model-agent",
    source: "model-1",
    sourceHandle: "model_ref",
    target: "agent-1",
    targetHandle: "model_ref",
    style: { stroke: "#a855f7", strokeDasharray: "5 4" },
  },
  {
    id: "e-agent-shell",
    source: "agent-1",
    sourceHandle: "exec",
    target: "shell-1",
    targetHandle: "exec",
  },
  {
    id: "e-shell-cond",
    source: "shell-1",
    sourceHandle: "exec",
    target: "cond-1",
    targetHandle: "exec",
  },
  {
    id: "e-cond-out",
    source: "cond-1",
    sourceHandle: "true",
    target: "out-1",
    targetHandle: "exec",
    style: { stroke: "#22c55e" },
    label: "pass",
  },
  {
    id: "e-cond-guard",
    source: "cond-1",
    sourceHandle: "false",
    target: "guard-1",
    targetHandle: "exec",
    style: { stroke: "#ef4444" },
    label: "fail",
  },
  {
    id: "e-guard-agent",
    source: "guard-1",
    sourceHandle: "retry",
    target: "agent-1",
    targetHandle: "feedback",
    animated: true,
    style: { stroke: "#22c55e", strokeWidth: 2 },
    label: "loop retry",
  },
];

export interface GraphStoreState {
  harnessTabs: HarnessTabState[];
  activeHarnessTabId: string;
  /**
   * Tabs holding a harness imported from outside (file, paste, drop) that uses
   * remote cloud models the user has not yet agreed to run, by tab id.
   */
  cloudReviewByTab: Record<string, string[]>;
  /** Bumped when a tab's workflow is replaced by a different one (New, template, open, import), so the Workflow Designer conversation of the old one is dropped. */
  architectEpochByTab: Record<string, number>;
  bumpArchitectEpoch: (tabId: string) => void;
  draftPersistenceError: string | null;
  acknowledgeCloudReview: (tabId: string) => void;
  savedLibraryName: string | null;
  dirty: boolean;
  autoSaveHarnesses: boolean;
  setAutoSaveHarnesses: (enabled: boolean) => void;
  markSaved: (libraryName?: string) => void;
  /** Names of the files in the workflow library. */
  savedWorkflowNames: string[];
  createHarnessTab: () => void;
  switchHarnessTab: (tabId: string) => void;
  closeHarnessTab: (tabId: string) => void;
  workflowName: string;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
  selectedNodeId: string | null;
  selectedBackend: RuntimeBackendKind;
  runStatus: RunStatus;
  activeRunId: string | null;
  nodeResults: Record<string, NodeExecutionResult>;
  currentIteration: number;
  maxIterations: number | null;
  runSummary: string | null;
  activeActivity: string | null;
  loadedModelName: string | null;
  loadedContextSize: number | null;
  modelLoadProgress: ModelLoadProgressEvent | null;
  modelDownloads: Record<string, ModelDownloadItem>;
  swarmAgents: Record<string, SwarmAgentLiveStatus>;
  swarmMessages: SwarmBoardLiveMessage[];
  swarmByTab: SwarmRunsByTab;
  swarmLatestRunByTab: SwarmLatestRunByTab;
  logs: RunLogEntry[];
  consoleOpen: boolean;
  pendingGate: HumanGatePrompt | null;
  customNodes: CustomNodeDef[];
  appMode: AppMode;
  locale: Locale;
  leftPanelOpen: boolean;
  rightPanelOpen: boolean;
  rightPanelTab: "inspector" | "architect";
  dimResourceEdges: boolean;
  tuningModalModelPath: string | null;
  editingCustomNode: CustomNodeDef | null;
  architectSeedPrompt: string | null;
  /** Send the seed prompt as soon as the Architect opens instead of only pre-filling it. */
  architectSeedAutoSend: boolean;
  agentRunning: boolean;
  agentActiveTitle: string | null;
  activeModelPath: string;
  setAppMode: (mode: AppMode) => void;
  setLocale: (locale: Locale) => void;
  setLeftPanelOpen: (open: boolean) => void;
  setRightPanelOpen: (open: boolean) => void;
  setActiveModelPath: (modelPath: string) => void;
  setModelLoadProgress: (ev: ModelLoadProgressEvent | null) => void;
  upsertModelDownload: (ev: ModelDownloadEvent) => void;
  startModelDownload: (repoId: string, filename: string, totalBytesHint?: number | null, revision?: string) => Promise<string | null>;
  /** Brings back the downloads an earlier session left unfinished and continues the ones nobody paused. */
  restoreModelDownloads: () => Promise<void>;
  cancelModelDownload: (repoId: string, filename: string) => Promise<void>;
  pauseModelDownload: (repoId: string, filename: string) => Promise<void>;
  resumeModelDownload: (repoId: string, filename: string) => Promise<void>;
  dismissModelDownload: (key: string) => void;
  clearFinishedDownloads: () => void;
  setRightPanelTab: (tab: "inspector" | "architect") => void;
  setDimResourceEdges: (dim: boolean) => void;
  openTuningModal: (modelPath: string | null) => void;
  setEditingCustomNode: (def: CustomNodeDef | null) => void;
  setArchitectSeedPrompt: (prompt: string | null, autoSend?: boolean) => void;
  setAgentStatus: (running: boolean, title?: string | null) => void;
  syncAgentContextToHarness: (workspace: string, modelPath: string) => void;
  setCustomNodes: (defs: CustomNodeDef[]) => void;
  addCustomNodeToCanvas: (def: CustomNodeDef) => void;
  attachResourceToNode: (
    targetNodeId: string,
    resourceKind: "local_model" | "skill" | "mcp_server" | "knowledge_rag" | "workspace"
  ) => void;
  duplicateNode: (id: string) => void;
  setWorkflowName: (name: string) => void;
  setSelectedNodeId: (id: string | null) => void;
  setSelectedBackend: (backend: RuntimeBackendKind) => void;
  setConsoleOpen: (open: boolean) => void;
  clearLogs: () => void;
  /** Closes that approval; another one that opened meanwhile stays. */
  clearPendingGate: (requestId: string) => void;
  newWorkflow: () => void;
  loadTemplate: (templateId: string, useDemo?: boolean) => void;
  prepareRun: () => void;
  applyEngineEvent: (event: EngineEvent & { tabId?: string }) => void;
  onNodesChange: (changes: NodeChange<LoorsFlowNode>[]) => void;
  onEdgesChange: (changes: EdgeChange<LoorsFlowEdge>[]) => void;
  onConnect: (connection: Connection) => void;
  addNode: (kind: LoorsNodeKind, position?: { x: number; y: number }) => void;
  /**
   * Adds a node linked to an anchor node (the selection by default): steps go to its
   * right on its first free flow output; resources attach to it when it accepts them.
   */
  addNodeConnected: (kind: LoorsNodeKind, anchorId?: string | null) => void;
  autoLayout: () => void;
  updateNodeTitle: (id: string, title: string) => void;
  updateNodeConfig: (id: string, patch: Record<string, unknown>, renamePort?: { from: string; to: string }) => void;
  deleteNode: (id: string) => void;
  deleteGraphElements: (nodeIds: string[], edgeIds: string[]) => void;
  undoGraphEdit: () => void;
  redoGraphEdit: () => void;
  exportWorkflow: () => LoorsWorkflowFile;
  importWorkflow: (
    file: LoorsWorkflowFile,
    libraryName?: string | null,
    opts?: {
      preserveModels?: boolean;
      preserveLibraryLink?: boolean;
      preserveSelection?: boolean;
      dirty?: boolean;
      /** Came from outside Loors (file, paste, drop): ask before its cloud models run. */
      external?: boolean;
    }
  ) => void;
}

const INITIAL_TAB_ID = "tab-1";
const FALLBACK_TAB: HarnessTabState = {
  id: INITIAL_TAB_ID,
  workflowName: "fix-tests-loop",
  savedLibraryName: null,
  dirty: false,
  nodes: INITIAL_NODES,
  edges: INITIAL_EDGES,
  selectedNodeId: null,
  runStatus: "idle",
  activeRunId: null,
  nodeResults: {},
  currentIteration: 0,
  maxIterations: null,
  runSummary: null,
  activeActivity: null,
  logs: [],
  pendingGate: null,
};
const BOOT_TABS = loadInitialTabsState(FALLBACK_TAB);
/** Restored drafts that were dropped for being malformed; the UI reports them once. */
export const BOOT_REJECTED_DRAFTS = BOOT_TABS.rejected;
/** The document projection when no harness is loaded. */
const NO_HARNESS: HarnessTabState = { ...FALLBACK_TAB, id: "", workflowName: "", nodes: [], edges: [] };
const BOOT_ACTIVE = BOOT_TABS.tabs.find((tab) => tab.id === BOOT_TABS.activeId) ?? BOOT_TABS.tabs[0] ?? NO_HARNESS;
const BOOT_CLOUD_REVIEW = loadCloudReview(BOOT_TABS.tabs.map((tab) => tab.id));
function withoutKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  if (!(key in record)) return record;
  const { [key]: _removed, ...rest } = record;
  return rest;
}

/** A failed download comes back on the next start unless the person takes it off the list. */
function forgetFailedDownload(item: ModelDownloadItem | undefined) {
  if (item?.stage !== "error") return;
  invoke("forget_model_download", { repoId: item.repo_id, filename: item.filename }).catch(() => {});
}

export const useGraphStore = create<GraphStoreState>((set, get, api) => ({
  ...createUiPreferencesSlice(set, get, api),
  ...createCustomNodesSlice(set, get, api),
  ...createHarnessRunSlice(set, get, api),
  ...createHarnessTabsSlice(set, get, api),
  ...createWorkflowIoSlice(set, get, api),
  ...createWorkflowLifecycleSlice(set, get, api),
  ...createGraphCanvasSlice(getVisibleNodePorts)(set, get, api),
  harnessTabs: BOOT_TABS.tabs,
  activeHarnessTabId: BOOT_ACTIVE.id,
  cloudReviewByTab: BOOT_CLOUD_REVIEW,
  architectEpochByTab: {},
  bumpArchitectEpoch: (tabId) =>
    set((s) => ({ architectEpochByTab: { ...s.architectEpochByTab, [tabId]: (s.architectEpochByTab[tabId] ?? 0) + 1 } })),
  draftPersistenceError: null,
  acknowledgeCloudReview: (tabId) =>
    set((s) => ({ cloudReviewByTab: withoutKey(s.cloudReviewByTab, tabId) })),
  savedLibraryName: BOOT_ACTIVE.savedLibraryName,
  dirty: BOOT_ACTIVE.dirty,
  workflowName: BOOT_ACTIVE.workflowName,
  nodes: BOOT_ACTIVE.nodes,
  edges: BOOT_ACTIVE.edges,
  selectedNodeId: null,
  selectedBackend: "auto",
  runStatus: "idle",
  activeRunId: null,
  nodeResults: {},
  currentIteration: 0,
  maxIterations: null,
  runSummary: null,
  activeActivity: null,
  loadedModelName: null,
  loadedContextSize: null,
  modelLoadProgress: null,
  modelDownloads: {},
  swarmAgents: {},
  swarmMessages: [],
  swarmByTab: {},
  swarmLatestRunByTab: {},
  logs: [],
  consoleOpen: false,
  savedWorkflowNames: [],
  pendingGate: null,
  architectSeedPrompt: null,
  architectSeedAutoSend: false,
  agentRunning: false,
  agentActiveTitle: null,
  activeModelPath: readActiveModelPath(),

  markSaved: (libraryName) => {
    const s = get();
    const libName = libraryName ?? s.savedLibraryName ?? s.workflowName;
    set({
      savedLibraryName: libName,
      dirty: false,
      harnessTabs: s.harnessTabs.map((t) =>
        t.id === s.activeHarnessTabId
          ? { ...t, savedLibraryName: libName, dirty: false, workflowName: s.workflowName }
          : t
      ),
    });
  },

  setModelLoadProgress: (modelLoadProgress) => set({ modelLoadProgress }),
  upsertModelDownload: (ev) => {
    const key = `${ev.repo_id}::${ev.filename}`;
    set((s) => {
      const prev = s.modelDownloads[key];
      // Connecting and checking the partial file count from zero: the bar stays where it was.
      const checking = ev.stage === "starting" && prev !== undefined && prev.downloaded_bytes > ev.downloaded_bytes;
      return {
        modelDownloads: {
          ...s.modelDownloads,
          [key]: {
            ...ev,
            ...(checking ? { downloaded_bytes: prev.downloaded_bytes, percent: prev.percent } : {}),
            total_bytes: ev.total_bytes ?? prev?.total_bytes ?? null,
            saved_path: ev.saved_path ?? prev?.saved_path ?? null,
            key,
            updatedAt: Date.now(),
          },
        },
      };
    });
  },
  startModelDownload: async (repoId, filename, totalBytesHint = null, revision) => {
    const key = `${repoId}::${filename}`;
    const existing = get().modelDownloads[key];
    if (existing && isDownloadInFlight(existing.stage)) {
      return null;
    }
    // Continuing an unfinished one keeps the bar where it was; the partial file is checked first.
    const resuming = existing?.stage === "interrupted" || existing?.stage === "error";
    set((s) => ({
      modelDownloads: {
        ...s.modelDownloads,
        [key]: {
          key,
          repo_id: repoId,
          filename,
          downloaded_bytes: resuming ? existing.downloaded_bytes : 0,
          total_bytes: totalBytesHint ?? null,
          percent: resuming ? existing.percent : 0,
          speed_bps: null,
          saved_path: null,
          stage: "starting",
          message:
            tr(get().locale, "Starting download: {filename}...", { filename }),
          updatedAt: Date.now(),
        },
      },
    }));
    try {
      const savedPath = await invoke<string>("download_hf_model", {
        repoId,
        filename,
        revision: revision ?? null,
      });
      set((s) => {
        const cur = s.modelDownloads[key];
        return {
          modelDownloads: {
            ...s.modelDownloads,
            [key]: {
              ...(cur ?? {
                key,
                repo_id: repoId,
                filename,
                downloaded_bytes: totalBytesHint ?? 0,
                total_bytes: totalBytesHint ?? null,
              }),
              percent: 100,
              speed_bps: null,
              saved_path: savedPath,
              stage: "done",
              message:
                tr(get().locale, "Downloaded: {filename}", { filename }),
              updatedAt: Date.now(),
            },
          },
        };
      });
      if (typeof window !== "undefined") {
        window.dispatchEvent(new CustomEvent("loors:models-changed"));
      }
      // A vision projector or the speech model is never a model to chat with.
      if (!get().activeModelPath) {
        // Auto-select only after discovery confirms the downloaded file is a model.
        try {
          const models = await invoke<LocalModelFile[]>("scan_local_models");
          const downloaded = models.find((m) => m.path.replace(/\\/g, "/") === savedPath.replace(/\\/g, "/"));
          if (downloaded && !isAuxiliaryModel(downloaded) && !get().activeModelPath) {
            get().setActiveModelPath(savedPath);
          }
        } catch {
          // A discovery failure must not turn a completed download into an error.
        }
      }
      return savedPath;
    } catch (err) {
      const msg = typeof err === "string" ? err : String(err);
      // Another window of the same server got there first: its events keep this row up to date.
      if (msg.includes("is already downloading")) return null;
      const isCancelled = msg.toLowerCase().includes("cancel");
      set((s) => {
        const cur = s.modelDownloads[key];
        return {
          modelDownloads: {
            ...s.modelDownloads,
            [key]: {
              ...(cur ?? {
                key,
                repo_id: repoId,
                filename,
                downloaded_bytes: 0,
                total_bytes: totalBytesHint ?? null,
                percent: null,
              }),
              speed_bps: null,
              stage: isCancelled ? "cancelled" : "error",
              message: msg,
              updatedAt: Date.now(),
            },
          },
        };
      });
      return null;
    }
  },
  restoreModelDownloads: async () => {
    let pending: ModelDownloadEvent[];
    try {
      pending = await invoke<ModelDownloadEvent[]>("list_pending_model_downloads");
    } catch {
      return;
    }
    if (!Array.isArray(pending)) return;
    for (const ev of pending) {
      // Already on screen: running, or restored by an earlier call.
      if (get().modelDownloads[`${ev.repo_id}::${ev.filename}`]) continue;
      get().upsertModelDownload(ev);
      if (ev.stage === "interrupted") {
        void get().startModelDownload(ev.repo_id, ev.filename, ev.total_bytes);
      }
    }
  },
  cancelModelDownload: async (repoId, filename) => {
    try {
      const running = await invoke<boolean>("cancel_model_download", { repoId, filename });
      // Paused since an earlier session: nothing is running that could report the cancellation.
      if (running === false) get().dismissModelDownload(`${repoId}::${filename}`);
    } catch {
      // ignore
    }
  },
  pauseModelDownload: async (repoId, filename) => {
    try {
      await invoke<boolean>("pause_model_download", { repoId, filename });
    } catch {
      // ignore
    }
  },
  resumeModelDownload: async (repoId, filename) => {
    try {
      const running = await invoke<boolean>("resume_model_download", { repoId, filename });
      const item = get().modelDownloads[`${repoId}::${filename}`];
      if (running === false && item?.stage === "paused") {
        // Paused since an earlier session: start it again, which continues from the partial file.
        get().upsertModelDownload({ ...item, stage: "interrupted" });
        void get().startModelDownload(repoId, filename, item.total_bytes);
      }
    } catch {
      // ignore
    }
  },
  dismissModelDownload: (key) => {
    forgetFailedDownload(get().modelDownloads[key]);
    set((s) => {
      const next = { ...s.modelDownloads };
      delete next[key];
      return { modelDownloads: next };
    });
  },
  clearFinishedDownloads: () => {
    Object.values(get().modelDownloads).forEach(forgetFailedDownload);
    set((s) => {
      const next: Record<string, ModelDownloadItem> = {};
      for (const [k, v] of Object.entries(s.modelDownloads)) {
        if (isDownloadInFlight(v.stage)) {
          next[k] = v;
        }
      }
      return { modelDownloads: next };
    });
  },
  setActiveModelPath: (modelPath) => {
    writePreference(undefined, "loors_active_model_path", modelPath);
    // Cloud URIs are "cloud::provider::model"; local models are file paths.
    const shortName = modelPath.startsWith("cloud::")
      ? modelPath.split("::").slice(2).join("::")
      : modelPath.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "";
    set({
      activeModelPath: modelPath,
      nodes: get().nodes.map((n) =>
        n.data.kind === "local_model" && modelPath
          ? {
              ...n,
              data: {
                ...n.data,
                title: shortName || n.data.title,
                config: { ...n.data.config, modelPath },
              },
            }
          : n
      ),
    });
  },
  setArchitectSeedPrompt: (architectSeedPrompt, autoSend = false) =>
    set({ architectSeedPrompt, architectSeedAutoSend: Boolean(architectSeedPrompt) && autoSend }),
  setAgentStatus: (agentRunning, agentActiveTitle = null) =>
    set({ agentRunning, agentActiveTitle }),
  syncAgentContextToHarness: (workspace, modelPath) =>
    set({
      nodes: get().nodes.map((n) => {
        if (n.data.kind === "task_input" && workspace && workspace !== ".") {
          return { ...n, data: { ...n.data, config: { ...n.data.config, workspace } } };
        }
        if (n.data.kind === "workspace" && workspace && workspace !== ".") {
          return { ...n, data: { ...n.data, config: { ...n.data.config, path: workspace } } };
        }
        if (n.data.kind === "local_model" && modelPath) {
          const shortName = modelPath.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "";
          return {
            ...n,
            data: {
              ...n.data,
              title: shortName || n.data.title,
              config: { ...n.data.config, modelPath },
            },
          };
        }
        return n;
      }),
    }),


  setSelectedNodeId: (selectedNodeId) => set({ selectedNodeId }),
  setSelectedBackend: (selectedBackend) => set({ selectedBackend }),
  setConsoleOpen: (consoleOpen) => set({ consoleOpen }),
}));

installHarnessDraftPersistence(useGraphStore);
