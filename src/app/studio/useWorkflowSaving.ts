/** Saving a workflow to the library, and closing its tab without losing changes. */

import { useState } from "react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate.ts";
import { workflowRevision } from "../../types/graph";
import type { StudioCore } from "./studioCore";

export function useWorkflowSaving({ prev, stopRun }: { prev: StudioCore; stopRun: (tabId: string) => Promise<boolean> }) {
  const {
    saveQueue,
    locale,
    activeHarnessTabId,
    setBanner,
    setPendingHarnessClose,
    setCloseError,
    closeInProgress,
    setClosingHarnessId,
    closeHarnessTab,
    harnessViewports,
    autoSaveHarnesses,
  } = prev;
  const [justSaved, setJustSaved] = useState(false);

  const getHarnessSnapshot = (tabId: string) => {
    const state = useGraphStore.getState();
    if (!tabId) return undefined;
    return tabId === state.activeHarnessTabId
      ? state
      : state.harnessTabs.find((tab) => tab.id === tabId);
  };

  const saveHarness = (tabId: string, fromArchitect = false) => {
    const revision = (snapshot: NonNullable<ReturnType<typeof getHarnessSnapshot>>) =>
      workflowRevision({ schemaVersion: 1, name: snapshot.workflowName, nodes: snapshot.nodes, edges: snapshot.edges });
    const applied = fromArchitect ? getHarnessSnapshot(tabId) : null;
    const save = saveQueue.current.then(async () => {
      const snapshot = getHarnessSnapshot(tabId);
      if (!snapshot) return false;
      if (applied && (revision(snapshot) !== revision(applied)
        || snapshot.savedLibraryName !== applied.savedLibraryName)) return false;
      const linkedName = snapshot.savedLibraryName;
      const workflowName = snapshot.workflowName.trim() || linkedName || "workflow";
      const name = linkedName || workflowName;
      const path = await invoke<string>("save_workflow_to_library", {
        name,
        createOnly: !linkedName,
        content: JSON.stringify({
          schemaVersion: 1,
          name: workflowName,
          exportedAt: new Date().toISOString(),
          nodes: snapshot.nodes,
          edges: snapshot.edges,
        }, null, 2),
      });
      const fileName = path.split(/[\\/]/).pop() ?? "";
      const libraryName = fileName.match(/^(.+?)(?:\.loors)?\.json$/i)?.[1] ?? name;
      const link = (patch: { savedLibraryName: string; dirty?: boolean }) => {
        const state = useGraphStore.getState();
        useGraphStore.setState({
          ...(state.activeHarnessTabId === tabId ? patch : {}),
          harnessTabs: state.harnessTabs.map((tab) => tab.id === tabId ? { ...tab, ...patch } : tab),
        });
      };
      const current = getHarnessSnapshot(tabId);
      if (!current) return false;
      const unchanged = current.savedLibraryName === linkedName && (fromArchitect
        ? revision(current) === revision(snapshot)
        : current.nodes === snapshot.nodes && current.edges === snapshot.edges
          && current.workflowName === snapshot.workflowName);
      if (!unchanged) {
        // It was edited meanwhile, but the file is there: without the link the next save would try
        // to create it again and be refused.
        if (!linkedName && !current.savedLibraryName) link({ savedLibraryName: libraryName });
        return false;
      }
      if (useGraphStore.getState().activeHarnessTabId === tabId) {
        useGraphStore.getState().markSaved(libraryName);
      } else {
        link({ savedLibraryName: libraryName, dirty: false });
      }
      return { name: libraryName, path };
    });
    saveQueue.current = save.then(() => {}, () => {});
    return save;
  };

  const saveFailure = (error: unknown) =>
    typeof error === "string" ? error : error instanceof Error ? error.message
      : tr(locale, "Could not save the workflow.");

  const handleSaveWorkflow = async (silent = false) => {
    const tabId = activeHarnessTabId;
    try {
      const saved = await saveHarness(tabId);
      if (saved && !silent) {
        setJustSaved(true);
        window.setTimeout(() => setJustSaved(false), 1600);
      }
    } catch (error) {
      setBanner(saveFailure(error));
    }
  };

  const dismissHarnessClose = () => {
    setPendingHarnessClose(null);
    setCloseError(null);
  };

  const finishHarnessClose = async (tabId: string, save: boolean, discard = false) => {
    if (closeInProgress.current) return;
    closeInProgress.current = true;
    setClosingHarnessId(tabId);
    setCloseError(null);
    try {
      if (save && !(await saveHarness(tabId))) {
        throw new Error(tr(locale, "The workflow changed during saving. Save again before closing."));
      }
      if (getHarnessSnapshot(tabId)?.runStatus === "running" && !(await stopRun(tabId))) {
        throw new Error(tr(locale, "Could not stop the run."));
      }
      if (!discard && getHarnessSnapshot(tabId)?.dirty) {
        throw new Error(tr(locale, "There are unsaved changes."));
      }
      closeHarnessTab(tabId);
      harnessViewports.current.delete(tabId);
      dismissHarnessClose();
    } catch (error) {
      setPendingHarnessClose(tabId);
      setCloseError(saveFailure(error));
    } finally {
      closeInProgress.current = false;
      setClosingHarnessId(null);
    }
  };

  const requestHarnessClose = (tabId: string) => {
    const tab = getHarnessSnapshot(tabId);
    if (!tab || closeInProgress.current) return;
    if (!tab.dirty || (autoSaveHarnesses && tab.savedLibraryName)) {
      void finishHarnessClose(tabId, tab.dirty);
    } else {
      setPendingHarnessClose(tabId);
    }
  };

  return {
    justSaved,
    setJustSaved,
    getHarnessSnapshot,
    saveHarness,
    saveFailure,
    handleSaveWorkflow,
    dismissHarnessClose,
    finishHarnessClose,
    requestHarnessClose,
  };
}
