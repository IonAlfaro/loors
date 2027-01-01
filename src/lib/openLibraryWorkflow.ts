/** Opens library files through the editor and reuses their open tabs. */

import { invoke } from "./bridge";
import { useGraphStore } from "../store/useGraphStore";
import { parseWorkflowJson } from "../types/graph";
import type { Translate } from "../translations/translate";

export interface SavedWorkflowEntry {
  name: string;
  path: string;
}

function findOpenTab(entry: SavedWorkflowEntry) {
  const state = useGraphStore.getState();
  const matches = (name: string | null) => name?.toLowerCase() === entry.name.toLowerCase();
  return matches(state.savedLibraryName)
    ? state.activeHarnessTabId
    : state.harnessTabs.find((tab) => tab.id !== state.activeHarnessTabId && matches(tab.savedLibraryName))?.id;
}

export async function openLibraryWorkflow(entry: SavedWorkflowEntry, L: Translate) {
  const switchTo = (tabId: string) => {
    useGraphStore.getState().switchHarnessTab(tabId);
    return L("\"{name}\" was already open", { name: entry.name });
  };
  const open = findOpenTab(entry);
  if (open) return switchTo(open);

  const raw = await invoke<string>("load_workflow_from_library", { path: entry.path });
  const openedMeanwhile = findOpenTab(entry);
  if (openedMeanwhile) return switchTo(openedMeanwhile);
  let workflow: ReturnType<typeof parseWorkflowJson>;
  try {
    workflow = parseWorkflowJson(raw);
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new Error(L("The workflow \"{name}\" is malformed and was not loaded: {reason}", { name: entry.name, reason }));
  }
  useGraphStore.getState().importWorkflow(workflow, entry.name);
  return L("Loaded workflow: {name}", { name: workflow.name });
}
