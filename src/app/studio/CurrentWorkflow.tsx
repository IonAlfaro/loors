/** The active workflow's name and document actions. */

import { useState } from "react";
import { ChevronDown, Pencil, Save, X } from "lucide-react";
import type { ContextMenuControl, ContextMenuItem } from "../../components/ContextMenu";
import { tr } from "../../translations/translate.ts";
import type { StudioCtx } from "../useStudioState";

export function CurrentWorkflow({ ctx, contextMenu }: { ctx: StudioCtx; contextMenu: ContextMenuControl }) {
  const { locale, workflowName, activeHarnessTabId, dirty, closingHarnessId, setWorkflowName, handleSaveWorkflow, requestHarnessClose } = ctx;
  const [draft, setDraft] = useState<string | null>(null);
  const title = workflowName || tr(locale, "Workflow");
  const items: ContextMenuItem[] = [
    { id: "rename", label: tr(locale, "Rename"), icon: <Pencil size={14} />, onSelect: () => setDraft(workflowName) },
    { id: "save", label: tr(locale, "Save to library"), icon: <Save size={14} />, onSelect: () => void handleSaveWorkflow() },
    {
      id: "close", label: tr(locale, "Close workflow"), icon: <X size={14} />, separatorBefore: true,
      disabled: closingHarnessId === activeHarnessTabId, onSelect: () => requestHarnessClose(activeHarnessTabId),
    },
  ];
  const commit = () => {
    if (draft !== null && draft !== workflowName) setWorkflowName(draft);
    setDraft(null);
  };
  return (
    <div className="workflow-current">
      {!activeHarnessTabId ? null : draft !== null ? (
        <input
          className="workflow-title-input"
          autoFocus
          value={draft}
          aria-label={tr(locale, "Workflow name")}
          onFocus={(event) => event.currentTarget.select()}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              setDraft(null);
            } else if (event.key === "Enter") {
              event.preventDefault();
              event.currentTarget.blur();
            }
          }}
        />
      ) : (
        <button
          type="button"
          className="workflow-title-button"
          aria-haspopup="menu"
          title={title}
          onContextMenu={(event) => contextMenu.open(event, items)}
          onClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            contextMenu.open({
              clientX: rect.left,
              clientY: rect.bottom + 4,
              preventDefault: () => event.preventDefault(),
              stopPropagation: () => event.stopPropagation(),
            }, items);
          }}
        >
          <span className="workflow-title-text">{title}</span>
          {dirty && <span className="workflow-title-unsaved" aria-label={tr(locale, "Unsaved changes")} />}
          <ChevronDown size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
