/** The tabs of the open workflows, with renaming, closing and their right-click menu. */

import { useRef } from "react";
import { Pencil, Save, X } from "lucide-react";
import type { ContextMenuControl, ContextMenuItem } from "../../components/ContextMenu";
import { tr } from "../../translations/translate.ts";
import { TabAddMenu } from "../TabAddMenu";
import type { StudioCtx } from "../useStudioState";

export function WorkflowTabs({ ctx, contextMenu }: { ctx: StudioCtx; contextMenu: ContextMenuControl }) {
  const {
    locale,
    switchHarnessTab,
    setRenamingHarness,
    handleSaveWorkflow,
    requestHarnessClose,
    harnessTabs,
    activeHarnessTabId,
    runStatus,
    workflowName,
    dirty,
    savedLibraryName,
    pendingGates,
    renamingHarness,
    setWorkflowName,
    closingHarnessId,
    setStudioWelcome,
    setLauncherOpen,
    setIoOpen,
  } = ctx;
  const nameBeforeRename = useRef("");
  const tabMenu = (tabId: string, isActive: boolean): ContextMenuItem[] => {
    const items: ContextMenuItem[] = [
      {
        id: "rename", label: tr(locale, "Rename"), icon: <Pencil size={14} />,
        onSelect: () => { if (!isActive) switchHarnessTab(tabId); setRenamingHarness(true); },
      },
    ];
    if (isActive) {
      items.push({
        id: "save", label: tr(locale, "Save to library"), icon: <Save size={14} />,
        onSelect: () => void handleSaveWorkflow(),
      });
    }
    items.push({
      id: "close", label: tr(locale, "Close tab"), icon: <X size={14} />, separatorBefore: true,
      onSelect: () => requestHarnessClose(tabId),
    });
    return items;
  };
  return (
    <div className="harness-tabs-scroll">
      {harnessTabs.map((tab, tabIndex) => {
        const isActive = tab.id === activeHarnessTabId;
        const status = isActive ? runStatus : tab.runStatus;
        const title = isActive ? workflowName : tab.workflowName;
        const duplicateTitle = harnessTabs.some((other) => other.id !== tab.id && (
          other.id === activeHarnessTabId ? workflowName : other.workflowName
        ) === title);
        const visibleTitle = duplicateTitle ? `${tabIndex + 1}. ${title}` : title;
        const tabDirty = isActive ? dirty : tab.dirty;
        const tabSavedName = isActive ? savedLibraryName : tab.savedLibraryName;
        const documentStatus = tabDirty
          ? (tr(locale, "Unsaved changes"))
          : tabSavedName ? (tr(locale, "Saved")) : "";
        const hasGate = (isActive ? pendingGates : tab.pendingGates).length > 0;
        return (
          <div
            key={tab.id}
            role="tab"
            aria-selected={isActive}
            className={`harness-tab ${isActive ? "active" : ""} ${status === "running" ? "is-running" : ""}`}
            tabIndex={0}
            onContextMenu={(event) => contextMenu.open(event, tabMenu(tab.id, isActive))}
            title={[visibleTitle, documentStatus].filter(Boolean).join(" · ")}
            onKeyDown={(event) => {
              if (event.target !== event.currentTarget || !["Enter", " "].includes(event.key)) return;
              event.preventDefault();
              if (!isActive) switchHarnessTab(tab.id);
            }}
            onClick={() => {
              if (!isActive) {
                switchHarnessTab(tab.id);
              }
            }}
          >
            <span
              className={`harness-tab-dot ${
                hasGate
                  ? "gate"
                  : status === "running"
                    ? "running"
                    : status === "completed"
                      ? "done"
                      : status === "failed"
                        ? "failed"
                        : ""
              }`}
            />
            {isActive && renamingHarness ? (
              <input
                className="harness-tab-rename"
                autoFocus
                value={workflowName}
                aria-label={tr(locale, "Workflow name")}
                onFocus={() => { nameBeforeRename.current = workflowName; }}
                onClick={(e) => e.stopPropagation()}
                onChange={(e) => setWorkflowName(e.target.value)}
                onBlur={() => setRenamingHarness(false)}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (e.key === "Escape" && workflowName !== nameBeforeRename.current) setWorkflowName(nameBeforeRename.current);
                  if (e.key === "Enter" || e.key === "Escape") setRenamingHarness(false);
                }}
              />
            ) : (
              <span
                className="harness-tab-title truncate-text"
                onDoubleClick={() => { if (isActive) setRenamingHarness(true); }}
              >
                {visibleTitle || (tr(locale, "Workflow"))}
              </span>
            )}
            {tabDirty && <span className="harness-tab-unsaved" aria-label={documentStatus} />}
            <button
              type="button"
              className="harness-tab-close"
              disabled={closingHarnessId === tab.id}
              title={tr(locale, "Close tab")}
              onClick={(e) => {
                e.stopPropagation();
                requestHarnessClose(tab.id);
              }}
            >
              <X size={12} />
            </button>
          </div>
        );
      })}
      <TabAddMenu
        locale={locale}
        onNew={() => { setStudioWelcome(false); setLauncherOpen(true); }}
        onOpenLibrary={() => setIoOpen(true)}
      />
    </div>
  );
}
