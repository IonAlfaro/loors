/** The saved workflows and what can be done with them: save, open, import, export and delete. */

import { useEffect, useMemo, useRef, useState } from "react";
import { invoke, isTauriDesktop } from "../../lib/bridge";
import { type GraphStoreState, useGraphStore } from "../../store/useGraphStore";
import type { Locale } from "../../translations/translate";
import type { Translate } from "../../translations/translate.ts";
import { parseWorkflowJson } from "../../types/graph";

interface SavedWorkflowEntry {
  name: string;
  path: string;
}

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
  const [pasteJson, setPasteJson] = useState("");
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
    // Two tabs on the same file would overwrite each other's changes.
    const state = useGraphStore.getState();
    const isIt = (name: string | null) => name?.toLowerCase() === entry.name.toLowerCase();
    const open = isIt(state.savedLibraryName)
      ? state.activeHarnessTabId
      : state.harnessTabs.find((tab) => tab.id !== state.activeHarnessTabId && isIt(tab.savedLibraryName))?.id;
    if (open) {
      state.switchHarnessTab(open);
      onNotice(L("\"{name}\" was already open", { name: entry.name }));
      onOpenWorkflow();
      return;
    }
    try {
      const raw = await invoke<string>("load_workflow_from_library", {
        path: entry.path,
      });
      let wf: ReturnType<typeof parseWorkflowJson>;
      try {
        wf = parseWorkflowJson(raw);
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        throw new Error(L("The workflow \"{name}\" is malformed and was not loaded: {reason}", { name: entry.name, reason }));
      }
      importWorkflow(wf, entry.name);
      onNotice(L("Loaded workflow: {name}", { name: wf.name }));
      onOpenWorkflow();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteFromLibrary = async (entry: SavedWorkflowEntry) => {
    try {
      await invoke("delete_workflow_from_library", { path: entry.path });
      refreshLibrary();
    } catch (err) {
      setErrorMsg(
        typeof err === "string"
          ? err
          : L("Could not delete workflow.")
      );
    }
  };

  /** Writes `content` to a file the user picks (desktop) or downloads it (browser). */
  const exportAs = async (name: string, content: string) => {
    setErrorMsg(null);
    setStatusMsg(null);
    if (isTauriDesktop()) {
      setExporting(true);
      try {
        const result = await invoke<
          { status: "saved"; path: string } | { status: "cancelled" | "picker_unavailable" }
        >("export_harness_file", {
          name,
          content,
          spanish: locale === "es",
        });
        if (result.status === "saved") {
          setStatusMsg(L("Saved to {path}", { path: result.path }));
          return;
        }
        if (result.status === "cancelled") return;
      } catch (error) {
        setErrorMsg(typeof error === "string" ? error : L("Could not export workflow."));
        return;
      } finally {
        setExporting(false);
      }
    }
    const blob = new Blob([content], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${name || "workflow"}.loors.json`;
    a.click();
    URL.revokeObjectURL(url);
    setStatusMsg(
      L("Exported {value}.loors.json", { value: name || "workflow" })
    );
  };

  /** The workflow open on the canvas. */
  const handleDownloadFile = async () => {
    if (!hasHarness) return;
    const data = exportWorkflow();
    await exportAs(data.name, JSON.stringify(data, null, 2));
  };

  /** A workflow already saved in the library, without opening it. */
  const handleExportFromLibrary = async (entry: SavedWorkflowEntry) => {
    setErrorMsg(null);
    try {
      const raw = await invoke<string>("load_workflow_from_library", { path: entry.path });
      await exportAs(entry.name, raw);
    } catch (err) {
      setErrorMsg(typeof err === "string" ? err : L("Could not export workflow."));
    }
  };

  const handleCopyJson = async () => {
    if (!hasHarness) return;
    const content = JSON.stringify(exportWorkflow(), null, 2);
    try {
      await navigator.clipboard.writeText(content);
      setStatusMsg(L("JSON copied to clipboard."));
    } catch {
      setErrorMsg(L("Could not access clipboard."));
    }
  };

  const handleImportFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setErrorMsg(null);
    try {
      const wf = parseWorkflowJson(await file.text());
      importWorkflow(wf, null, { external: true });
      onNotice(L("Imported: {name}", { name: wf.name }));
      onOpenWorkflow();
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : L("Invalid JSON file.")
      );
    }
    e.target.value = "";
  };

  const handleImportPaste = () => {
    setErrorMsg(null);
    try {
      const wf = parseWorkflowJson(pasteJson);
      importWorkflow(wf, null, { external: true });
      setPasteJson("");
      onNotice(L("Imported from JSON: {name}", { name: wf.name }));
      onOpenWorkflow();
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : L("Invalid JSON.")
      );
    }
  };

  return {
    search,
    handleSaveLibrary,
    handleDownloadFile,
    exporting,
    handleCopyJson,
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
    pasteJson,
    setPasteJson,
    handleImportPaste,
  };
}

export type WorkflowLibrary = ReturnType<typeof useWorkflowLibrary>;
