import type { StoreApi } from "zustand";
import { harnessDocumentSignature, persistHarnessDraft, type HarnessDraftSnapshot, type PersistedDocumentTab } from "./harnessPersistence.ts";
import { snapshotActiveTab } from "./harnessRunState.ts";
import type { GraphStoreState } from "./useGraphStore";

type DraftStore = Pick<StoreApi<GraphStoreState>, "getState" | "setState" | "subscribe">;
type StorageWriterFactory = () => Pick<Storage, "setItem"> | null;
type TimerHost = {
  setTimeout(handler: () => void, timeout?: number): number;
  clearTimeout(id: number): void;
};

const browserStorage: StorageWriterFactory = () =>
  typeof window === "undefined" ? null : window.localStorage;

function draftSnapshot(state: GraphStoreState): HarnessDraftSnapshot {
  const active = snapshotActiveTab(state);
  const tabs: PersistedDocumentTab[] = state.harnessTabs.map((tab) => {
    const source = tab.id === state.activeHarnessTabId ? active : tab;
    return {
      id: source.id,
      workflowName: source.workflowName,
      savedLibraryName: source.savedLibraryName,
      dirty: source.dirty,
      nodes: source.nodes,
      edges: source.edges,
    };
  });
  return { activeId: state.activeHarnessTabId, tabs };
}

/** Whether anything the draft is made of may differ. A run changes the store with every log line. */
function sameDocuments(a: GraphStoreState, b: GraphStoreState): boolean {
  return a.nodes === b.nodes && a.edges === b.edges && a.harnessTabs === b.harnessTabs
    && a.activeHarnessTabId === b.activeHarnessTabId && a.workflowName === b.workflowName
    && a.savedLibraryName === b.savedLibraryName && a.dirty === b.dirty
    && a.cloudReviewByTab === b.cloudReviewByTab;
}

/** Subscribe to editable document revisions and persist with a bounded debounce. */
export function installHarnessDraftPersistence(
  store: DraftStore,
  storageFactory: StorageWriterFactory = browserStorage,
  timers: TimerHost | null = typeof window === "undefined" ? null : window,
  lifecycle: Pick<Window, "addEventListener" | "removeEventListener"> | null = typeof window === "undefined" ? null : window,
): () => void {
  if (!timers) return () => {};
  let persistTimer: number | null = null;
  let persistMaxTimer: number | null = null;
  let latestState = store.getState();
  let lastRevision = harnessDocumentSignature(draftSnapshot(latestState), latestState.cloudReviewByTab);

  const clearTimers = () => {
    if (persistTimer !== null) timers.clearTimeout(persistTimer);
    if (persistMaxTimer !== null) timers.clearTimeout(persistMaxTimer);
    persistTimer = null;
    persistMaxTimer = null;
  };
  const flush = () => {
    clearTimers();
    const state = latestState;
    let failure: string | null;
    try {
      const storage = storageFactory();
      failure = storage
        ? persistHarnessDraft(storage, draftSnapshot(state), state.cloudReviewByTab)
        : "Local storage is unavailable";
    } catch (error) {
      failure = error instanceof Error ? error.message : String(error);
    }
    if (store.getState().draftPersistenceError !== failure) {
      store.setState({ draftPersistenceError: failure });
    }
  };
  let seen = latestState;
  const unsubscribe = store.subscribe((state) => {
    if (sameDocuments(state, seen)) return;
    seen = state;
    const revision = harnessDocumentSignature(draftSnapshot(state), state.cloudReviewByTab);
    if (revision === lastRevision) return;
    lastRevision = revision;
    latestState = state;
    if (persistTimer !== null) timers.clearTimeout(persistTimer);
    persistTimer = timers.setTimeout(flush, 400);
    if (persistMaxTimer === null) persistMaxTimer = timers.setTimeout(flush, 2000);
  });
  const flushPending = () => {
    if (persistTimer !== null) flush();
  };
  lifecycle?.addEventListener("pagehide", flushPending);
  return () => {
    unsubscribe();
    lifecycle?.removeEventListener("pagehide", flushPending);
    flushPending();
  };
}