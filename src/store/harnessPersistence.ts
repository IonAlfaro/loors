export const TABS_STORAGE_KEY = "loors_harness_tabs_v1";
export const CLOUD_REVIEW_STORAGE_KEY = "loors_cloud_review_v1";

export interface PersistedDocumentTab {
  id: string;
  workflowName: string;
  savedLibraryName: string | null;
  dirty?: boolean;
  nodes: unknown[];
  edges: unknown[];
}

export interface HarnessDraftSnapshot {
  activeId: string;
  tabs: PersistedDocumentTab[];
}

function documentTab(tab: PersistedDocumentTab): Record<string, unknown> {
  return {
    id: tab.id,
    workflowName: tab.workflowName,
    savedLibraryName: tab.savedLibraryName,
    dirty: tab.dirty,
    nodes: tab.nodes.map((rawNode) => {
      const { selected, dragging, resizing, measured, data, ...node } = rawNode as Record<string, unknown>;
      const { status, statusMessage, ...documentData } = (data ?? {}) as Record<string, unknown>;
      return { ...node, data: documentData };
    }),
    edges: tab.edges.map((rawEdge) => {
      const { selected, ...edge } = rawEdge as Record<string, unknown>;
      return edge;
    }),
  };
}

/** A stable signature of editable documents, excluding live execution/UI state. */
export function harnessDocumentSignature(snapshot: HarnessDraftSnapshot, cloudReview: unknown): string {
  return JSON.stringify({
    activeId: snapshot.activeId,
    tabs: snapshot.tabs.map(documentTab),
    cloudReview,
  });
}

/** Persist the local recovery copy, returning a safe user-visible error on failure. */
export function persistHarnessDraft(
  storage: Pick<Storage, "setItem">,
  snapshot: HarnessDraftSnapshot,
  cloudReview: unknown,
): string | null {
  try {
    storage.setItem(TABS_STORAGE_KEY, JSON.stringify(snapshot));
    storage.setItem(CLOUD_REVIEW_STORAGE_KEY, JSON.stringify(cloudReview));
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}
