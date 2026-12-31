/** Applies the changes the architect proposes, and undoes them. */

import type { Dispatch, SetStateAction } from "react";
import { type GraphStoreState, useGraphStore } from "../../store/useGraphStore";
import { type Locale, tr } from "../../translations/translate.ts";
import { applyGraphPatch, summarizeGraphPatch, workflowRevision } from "../../types/graph";
import type { ArchitectChatProps, ChatMsg } from "./useArchitectChatState";

export function useProposals({
  onApplyGraph,
  locale,
  exportWorkflow,
  setMessages,
  setError,
}: {
  onApplyGraph: ArchitectChatProps["onApplyGraph"];
  locale: Locale;
  exportWorkflow: GraphStoreState["exportWorkflow"];
  setMessages: Dispatch<SetStateAction<ChatMsg[]>>;
  setError: Dispatch<SetStateAction<string | null>>;
}) {
  const applyProposal = (message: ChatMsg, undo = false) => {
    const state = useGraphStore.getState();
    const current = exportWorkflow();
    const revision = workflowRevision(current);
    setError(null);
    if (state.activeHarnessTabId !== message.tabId || state.runStatus === "running") {
      setError(tr(locale, "Open the original tab and stop any run before changing the workflow."));
      return;
    }
    const applied = message.applied;
    if (undo && applied) {
      if (revision !== applied.revision) {
        setError(tr(locale, "The workflow changed after the proposal was applied. Undo would replace those edits."));
        return;
      }
      onApplyGraph(applied.workflow, {
        isPatch: Boolean(message.patch),
        summary: tr(locale, "Changes reverted"),
        restore: applied,
      });
      setMessages((prev) => prev.map((item) => item.id === message.id ? { ...item, applied: undefined } : item));
      return;
    }
    if (applied) return;
    if (revision !== message.baseRevision) {
      setError(tr(locale, "The workflow changed since this proposal was requested. Ask for a new proposal for the current graph."));
      return;
    }
    const workflow = message.patch ? applyGraphPatch(current, message.patch) : message.workflow;
    if (!workflow) return;
    onApplyGraph(workflow, {
      isPatch: Boolean(message.patch),
      summary: message.patch?.summary || (message.patch ? summarizeGraphPatch(message.patch, locale) : undefined),
    });
    const snapshot = {
      revision: workflowRevision(exportWorkflow()),
      workflow: current,
      libraryName: state.savedLibraryName,
      dirty: state.dirty,
    };
    setMessages((prev) => prev.map((item) => item.id === message.id ? { ...item, applied: snapshot } : item));
  };

  return { applyProposal };
}
