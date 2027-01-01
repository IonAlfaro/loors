/** The saved workflows and what can be done with them: save, open, import, export and delete. */

import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import type { GraphStoreState } from "../../store/useGraphStore";
import type { Locale } from "../../translations/translate";
import type { Translate } from "../../translations/translate.ts";
import { parseWorkflowJson } from "../../types/graph";
import { openLibraryWorkflow, type SavedWorkflowEntry } from "../../lib/openLibraryWorkflow";
import { useWorkflowShortcuts } from "../../store/workflowShortcuts";
import { openWorkflowWithFeedback } from "../../app/studio/workflowOpening";
import { exportWorkflowApp, importWorkflowApp } from "../../app/miniapps/workflowAppTransfer";
import type { MiniApp } from "../../app/miniapps/model";
import { useGraphStore } from "../../store/useGraphStore";
import type { LoorsWorkflowFile } from "../../types/graph";

export function useWorkflowLibrary({
  open,
  onOpenWorkflow,
  onNotice,
  onSave,
  locale,
  L,
  exportWorkflow,
  hasHarness,
  importWorkflow,
}: {
  open: boolean;
  onOpenWorkflow: () => void;
  onNotice: (msg: string) => void;
  onSave: () => Promise<{ name: string; path: string; } | false>;
  locale: Locale;
  L: Translate;
  exportWorkflow: GraphStoreState["exportWorkflow"];
  hasHarness: boolean;
  importWorkflow: GraphStoreState["importWorkflow"];
}) {
  const [search, setSearch] = useState("");
  const [savedList, setSavedList] = useState<SavedWorkflowEntry[]>([]);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);

  const refreshLibrary = () => {
    invoke<SavedWorkflowEntry[]>("list_saved_workflows")
      .then(setSavedList)
      .catch(() => setSavedList([]));
  };

  useEffect(() => {
    if (!open) return;
    setStatusMsg(null);
    setErrorMsg(null);
    setSearch("");
    refreshLibrary();
  }, [open]);

  const filteredSaved = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return savedList;
    return savedList.filter(
      (e) =>
        e.name.toLowerCase().includes(q) ||
        e.path.toLowerCase().includes(q)
    );
  }, [savedList, search]);

  const handleSaveLibrary = async () => {
    if (!hasHarness) return;
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const saved = await onSave();
      if (!saved) {
        setErrorMsg(L("The workflow changed during saving. Save again to keep the latest changes."));
        return;
      }
      setStatusMsg(L("Saved to library: {path}", { path: saved.path }));
      onNotice(L("Saved: {name}", { name: saved.name }));
      refreshLibrary();
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    }
  };

  const handleLoadFromLibrary = async (entry: SavedWorkflowEntry) => {
    setErrorMsg(null);
    try {
      await openWorkflowWithFeedback(async () => {
        onNotice(await openLibraryWorkflow(entry, L));
        onOpenWorkflow();
      });
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteFromLibrary = async (entry: SavedWorkflowEntry) => {
    try {
      await invoke("delete_workflow_from_library", { path: entry.path });
      useWorkflowShortcuts.getState().setPinned(entry, false);
      refreshLibrary();
    } catch (err) {
      setErrorMsg(
        typeof err === "string"
          ? err
          : L("Could not delete workflow.")
      );
    }
  };

  const exportPackage = async (workflow: LoorsWorkflowFile, libraryName: string) => {
    setErrorMsg(null);
    setStatusMsg(null);
    setExporting(true);
    try {
      const apps = await invoke<MiniApp[]>("list_miniapps");
      const app = apps.find((item) => item.workflowName === libraryName);
      if (await exportWorkflowApp(workflow, app, locale === "es")) {
        setStatusMsg(L("Application package exported."));
      }
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setExporting(false);
    }
  };

  const handleDownloadFile = async () => {
    if (!hasHarness) return;
    const workflow = exportWorkflow();
    await exportPackage(workflow, useGraphStore.getState().savedLibraryName ?? workflow.name);
  };

  const handleExportFromLibrary = async (entry: SavedWorkflowEntry) => {
    try {
      const raw = await invoke<string>("load_workflow_from_library", { path: entry.path });
      await exportPackage(parseWorkflowJson(raw), entry.name);
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    }
  };

  const handleImportFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    e.target.value = "";
    setErrorMsg(null);
    try {
      await openWorkflowWithFeedback(async () => {
        if (file.size > 8 * 1024 * 1024) throw new Error(L("Application package is too large."));
        const raw = await file.text();
        if (!file.name.toLowerCase().endsWith(".loorsapp")) throw new Error(L("Choose a .loorsapp file."));
        const { workflow, application } = await importWorkflowApp(raw);
        const path = application?.workflowPath;
        // Workflow-only packages are saved to the library as well.
        const libraryName = path?.split(/[\\/]/).pop()?.replace(/\.loors\.json$/i, "") ?? workflow.name;
        importWorkflow(workflow, libraryName, { external: true });
        onNotice(application
          ? L("Application imported as a draft: {name}", { name: application.name })
          : L("Imported: {name}", { name: workflow.name }));
        onOpenWorkflow();
      });
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : L("Invalid JSON file.")
      );
    }
  };


  return {
    search,
    handleSaveLibrary,
    handleDownloadFile,
    exporting,
    savedList,
    setSearch,
    fileRef,
    handleImportFile,
    statusMsg,
    errorMsg,
    filteredSaved,
    handleLoadFromLibrary,
    handleExportFromLibrary,
    handleDeleteFromLibrary,
  };
}

export type WorkflowLibrary = ReturnType<typeof useWorkflowLibrary>;
