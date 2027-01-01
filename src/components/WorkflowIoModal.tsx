/** The workflow library: open, import, export and start from a template. */

import { ModalBackdrop } from "./ModalBackdrop";
import { useMemo, useState } from "react";
import {
  ClipboardCopy,
  Download,
  FolderOpen,
  Save,
  Search,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { HARNESS_TEMPLATES } from "../templates/harnesses";
import { translator } from "../translations/translate.ts";
import { useWorkflowLibrary } from "./library/useWorkflowLibrary";

interface WorkflowIoModalProps {
  open: boolean;
  onClose: () => void;
  onOpenWorkflow: () => void;
  onSave: () => Promise<{ name: string; path: string } | false>;
  onNotice: (msg: string) => void;
}

export function WorkflowIoModal({ open, onClose, onOpenWorkflow, onNotice, onSave }: WorkflowIoModalProps) {
  const { locale, t } = useI18n();
  const L = translator(locale);
  const workflowName = useGraphStore((s) => s.workflowName);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  // With nothing loaded there is no document to save or export.
  const activeTabId = useGraphStore((s) => s.activeHarnessTabId);
  const hasHarness = activeTabId !== "";
  const tabs = useGraphStore((s) => s.harnessTabs);
  const dirty = useGraphStore((s) => s.dirty);
  const switchHarnessTab = useGraphStore((s) => s.switchHarnessTab);
  const importWorkflow = useGraphStore((s) => s.importWorkflow);
  const loadTemplate = useGraphStore((s) => s.loadTemplate);

  const [tab, setTab] = useState<"library" | "templates" | "json">("library");
  const library = useWorkflowLibrary({
    open,
    onOpenWorkflow,
    onNotice,
    onSave,
    locale,
    L,
    exportWorkflow,
    hasHarness,
    importWorkflow,
  });
  const {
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
  } = library;

  const query = search.trim().toLowerCase();
  const openTabs = tabs.map((tab) => ({
    id: tab.id,
    name: tab.id === activeTabId ? workflowName : tab.workflowName,
    dirty: tab.id === activeTabId ? dirty : tab.dirty,
  })).filter((tab) => tab.name.toLowerCase().includes(query));

  const filteredTemplates = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return HARNESS_TEMPLATES;
    return HARNESS_TEMPLATES.filter((tpl) => {
      const { title, input, output } = tpl.copy[locale];
      return [title, input, output].some((value) => value.toLowerCase().includes(q));
    });
  }, [locale, search]);

  if (!open) return null;

  return (
    <ModalBackdrop label={t("library.title")} onClose={onClose}>
      <div
        className="modal-card modal-wide workflow-library-dialog"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <div className="modal-title">
            <FolderOpen size={18} />
            <span>{t("library.title")}</span>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label={t("models.close")}
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        <div className="io-modal-toolbar">
          <div className="io-current" role="group" aria-label={L("Open workflow")}>
            <div className="io-current-info">
              <span className="io-current-label">{L("Open now")}</span>
              <span className="io-current-name truncate-text" title={workflowName}>
                {hasHarness ? workflowName || L("Untitled") : L("None open")}
              </span>
            </div>
            <div className="io-actions">
              <button type="button" className="btn-primary" title={workflowName} onClick={handleSaveLibrary} disabled={!hasHarness}>
                <Save size={14} />
                <span>{t("library.save")}</span>
              </button>
              <button type="button" className="icon-btn" title={t("library.export")} aria-label={t("library.export")} onClick={handleDownloadFile} disabled={exporting || !hasHarness}>
                <Download size={16} />
              </button>
              <button type="button" className="icon-btn" title={t("library.copyJson")} aria-label={t("library.copyJson")} onClick={handleCopyJson} disabled={!hasHarness}>
                <ClipboardCopy size={16} />
              </button>
            </div>
          </div>

          <div className="io-tabs-bar">
            <div className="io-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={tab === "library"}
                className={`io-tab-btn ${tab === "library" ? "active" : ""}`}
                onClick={() => setTab("library")}
              >
                <span>{L("My workflows")}</span>
                <span className="io-tab-count">{savedList.length}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === "templates"}
                className={`io-tab-btn ${tab === "templates" ? "active" : ""}`}
                onClick={() => setTab("templates")}
              >
                <span>{L("Templates")}</span>
                <span className="io-tab-count">{HARNESS_TEMPLATES.length}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === "json"}
                className={`io-tab-btn ${tab === "json" ? "active" : ""}`}
                onClick={() => setTab("json")}
              >
                <span>{L("Paste JSON")}</span>
              </button>
            </div>

            {tab !== "json" && (
              <div className="io-search-box">
                <Search size={14} />
                <input
                  type="text"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={
                    tab === "library"
                      ? L("Filter workflows...")
                      : L("Filter templates...")
                  }
                />
              </div>
            )}
            <button type="button" className="btn-secondary io-import-btn" onClick={() => fileRef.current?.click()}>
              <Upload size={14} />
              <span>{t("library.import")}</span>
            </button>
            <input ref={fileRef} type="file" accept=".json,.loors.json" hidden onChange={handleImportFile} />
          </div>
        </div>

        <div className="modal-body" style={{ paddingTop: 10 }}>
          {statusMsg && <div className="hw-note">{statusMsg}</div>}
          {errorMsg && <div className="hw-error">{errorMsg}</div>}

          {tab === "library" && (
            <>
              {openTabs.length > 0 && (
                <section className="io-workflow-section" aria-labelledby="open-workflow-list">
                  <h3 id="open-workflow-list">{L("Open workflows")}</h3>
                  <div className="installed-list">
                    {openTabs.map((tab) => (
                      <div key={tab.id} className="installed-item">
                        <div className="installed-meta">
                          <div className="installed-name">{tab.name || L("Untitled")}</div>
                          {tab.dirty && <div className="installed-path">{L("Unsaved changes")}</div>}
                        </div>
                        <button
                          type="button"
                          className="btn-secondary"
                          onClick={() => {
                            switchHarnessTab(tab.id);
                            onOpenWorkflow();
                          }}
                        >
                          {L("Open")}
                        </button>
                      </div>
                    ))}
                  </div>
                </section>
              )}
              <section className="io-workflow-section" aria-labelledby="saved-workflow-list">
                <h3 id="saved-workflow-list">{L("Saved workflows")}</h3>
                <div className="installed-list">
                  {filteredSaved.length === 0 ? (
                    <div className="hw-note">
                      {savedList.length === 0
                        ? L("No saved workflows yet. Click Save to library, or drag & drop any .loors.json directly onto the canvas.")
                        : L("No saved workflows match your search.")}
                    </div>
                  ) : (
                    filteredSaved.map((entry) => (
                      <div key={entry.path} className="installed-item">
                        <div className="installed-meta">
                          <div className="installed-name">{entry.name}</div>
                          <div className="installed-path">{entry.path}</div>
                        </div>
                        <button
                          type="button"
                          className="btn-secondary"
                          onClick={() => handleLoadFromLibrary(entry)}
                        >
                          {L("Open")}
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          title={L("Export to a file")}
                          aria-label={`${L("Export")} ${entry.name}`}
                          disabled={exporting}
                          onClick={() => handleExportFromLibrary(entry)}
                        >
                          <Download size={14} />
                        </button>
                        <button
                          type="button"
                          className="icon-btn danger"
                          title={L("Delete workflow")}
                          onClick={() => handleDeleteFromLibrary(entry)}
                        >
                          <Trash2 size={14} />
                        </button>
                      </div>
                    ))
                  )}
                </div>
              </section>
            </>
          )}

          {tab === "templates" && (
            <div className="installed-list">
              {filteredTemplates.length === 0 ? (
                <div className="hw-note">
                  {L("No templates match your search.")}
                </div>
              ) : (
                filteredTemplates.map((tpl) => {
                  const { title, input, output } = tpl.copy[locale];
                  const openTemplate = () => {
                    loadTemplate(tpl.id);
                    onNotice(L("Template opened in a new tab · {title}", { title }));
                    onOpenWorkflow();
                  };
                  return (
                    <div key={tpl.id} className="installed-item io-template">
                      <div className="installed-meta">
                        <div className="installed-name">{title}</div>
                        <dl className="io-template-details">
                          <dt>{L("Setup")}</dt>
                          <dd>{input}</dd>
                          <dt>{L("Output")}</dt>
                          <dd>{output}</dd>
                        </dl>
                      </div>
                      <div className="io-template-actions">
                        <button type="button" className="btn-secondary" onClick={openTemplate}>
                          {L("Use template")}
                        </button>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          )}

          {tab === "json" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <label className="field">
                <span>
                  {L("Import by pasting JSON directly")}
                </span>
                <textarea
                  rows={10}
                  placeholder={L("Paste .loors.json content here {\"schemaVersion\": 1, \"name\": \"...\", \"nodes\": [...], \"edges\": [...]}")}
                  value={pasteJson}
                  onChange={(e) => setPasteJson(e.target.value)}
                />
              </label>
              <div style={{ display: "flex", justifyContent: "flex-end" }}>
                <button
                  type="button"
                  className="btn-primary"
                  disabled={!pasteJson.trim()}
                  onClick={handleImportPaste}
                >
                  <Upload size={14} />
                  <span>{L("Import pasted JSON")}</span>
                </button>
              </div>
            </div>
          )}
        </div>

      </div>
    </ModalBackdrop>
  );
}
