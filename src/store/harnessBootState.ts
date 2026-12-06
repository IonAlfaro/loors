import type { LoorsFlowEdge, LoorsFlowNode } from "../types/graph.ts";
import { CLOUD_REVIEW_STORAGE_KEY, TABS_STORAGE_KEY } from "./harnessPersistence.ts";
import type { HarnessTabState } from "./harnessRunState.ts";

type StorageReader = Pick<Storage, "getItem">;
type StorageReaderFactory = () => StorageReader | null;

interface PersistedHarnessTab {
  id: string;
  workflowName: string;
  savedLibraryName: string | null;
  dirty?: boolean;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
}

const browserStorage: StorageReaderFactory = () =>
  typeof window === "undefined" ? null : window.localStorage;

export function loadInitialTabsState(
  fallback: HarnessTabState,
  storageFactory: StorageReaderFactory = browserStorage,
): { tabs: HarnessTabState[]; activeId: string } {
  try {
    const storage = storageFactory();
    const raw = storage?.getItem(TABS_STORAGE_KEY);
    if (!raw) return { tabs: [fallback], activeId: fallback.id };
    const parsed = JSON.parse(raw) as { activeId?: string; tabs?: PersistedHarnessTab[] };
    if (!Array.isArray(parsed.tabs) || parsed.tabs.length === 0) {
      return { tabs: [fallback], activeId: fallback.id };
    }
    const hydrated: HarnessTabState[] = parsed.tabs
      .filter((tab) => tab && typeof tab.id === "string" && Array.isArray(tab.nodes))
      .map((tab) => ({
        id: tab.id,
        workflowName: tab.workflowName || "harness",
        savedLibraryName: tab.savedLibraryName ?? null,
        dirty: Boolean(tab.dirty),
        nodes: tab.nodes.map((node) => ({
          ...node,
          type: "loorsNode" as const,
          data: { ...node.data, status: "idle" as const, statusMessage: null },
        })),
        edges: Array.isArray(tab.edges) ? tab.edges : [],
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
      }));
    if (hydrated.length === 0) return { tabs: [fallback], activeId: fallback.id };
    const activeId = hydrated.some((tab) => tab.id === parsed.activeId)
      ? parsed.activeId as string
      : hydrated[0].id;
    return { tabs: hydrated, activeId };
  } catch {
    return { tabs: [fallback], activeId: fallback.id };
  }
}

export function loadCloudReview(
  tabIds: string[],
  storageFactory: StorageReaderFactory = browserStorage,
): Record<string, string[]> {
  try {
    const parsed = JSON.parse(storageFactory()?.getItem(CLOUD_REVIEW_STORAGE_KEY) || "{}") as unknown;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, string[]> = {};
    for (const [id, models] of Object.entries(parsed as Record<string, unknown>)) {
      if (!tabIds.includes(id) || !Array.isArray(models)) continue;
      const list = models.filter((model): model is string => typeof model === "string");
      if (list.length > 0) out[id] = list;
    }
    return out;
  } catch {
    return {};
  }
}