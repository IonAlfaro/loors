/** The tabs the Studio opens with, from what was saved the last time. */

import { parseWorkflowJson, type LoorsFlowEdge, type LoorsFlowNode } from "../types/graph.ts";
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

/** The document of a restored draft, or why it would not load. */
function readDraft(tab: PersistedHarnessTab): Pick<PersistedHarnessTab, "nodes" | "edges"> | string {
  try {
    return parseWorkflowJson(JSON.stringify({
      name: tab.workflowName || "harness",
      nodes: tab.nodes,
      edges: Array.isArray(tab.edges) ? tab.edges : [],
    }));
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

export interface BootTabs {
  tabs: HarnessTabState[];
  activeId: string;
  /** Drafts dropped because they are malformed, with the reason, so the UI can say so. */
  rejected: { name: string; reason: string }[];
}

export function loadInitialTabsState(
  fallback: HarnessTabState,
  storageFactory: StorageReaderFactory = browserStorage,
): BootTabs {
  const rejected: BootTabs["rejected"] = [];
  const starter = (): BootTabs => ({ tabs: [fallback], activeId: fallback.id, rejected });
  try {
    const storage = storageFactory();
    const raw = storage?.getItem(TABS_STORAGE_KEY);
    if (!raw) return starter();
    const parsed = JSON.parse(raw) as { activeId?: string; tabs?: PersistedHarnessTab[] };
    if (!Array.isArray(parsed.tabs)) return starter();
    // Closing the last harness is saved as an empty list with no active tab:
    // that is a choice to have nothing loaded, not a missing draft.
    if (parsed.tabs.length === 0) {
      return parsed.activeId === "" ? { tabs: [], activeId: "", rejected } : starter();
    }
    const hydrated: HarnessTabState[] = parsed.tabs
      .filter((tab) => tab && typeof tab.id === "string" && Array.isArray(tab.nodes))
      .flatMap((tab) => {
        const draft = readDraft(tab);
        if (typeof draft !== "string") return [{ ...tab, ...draft }];
        rejected.push({ name: tab.workflowName || "harness", reason: draft });
        return [];
      })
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
        edges: tab.edges,
        selectedNodeId: null,
        runStatus: "idle",
        activeRunId: null,
        nodeResults: {},
        currentIteration: 0,
        maxIterations: null,
        runSummary: null,
        activeActivity: null,
        logs: [],
        pendingGates: [],
      }));
    if (hydrated.length === 0) return starter();
    const activeId = hydrated.some((tab) => tab.id === parsed.activeId)
      ? parsed.activeId as string
      : hydrated[0].id;
    return { tabs: hydrated, activeId, rejected };
  } catch {
    return starter();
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