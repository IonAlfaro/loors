/** Local recovery for interface designs while their published version remains on the engine. */

import { readPreference, writePreference } from "../../store/uiPreferences";
import { parseDesignProposal, type MiniAppDesign } from "./model";

export interface InterfaceDraft {
  id: string;
  name: string;
  design: MiniAppDesign;
}

export function draftStorageKey(tabId: string, libraryName: string | null) {
  return libraryName === null
    ? `loors_miniapp_draft_v1:tab:${tabId}`
    : `loors_miniapp_draft_v1:library:${libraryName.toLowerCase()}`;
}

export function readInterfaceDraft(key: string, publishedId?: string): InterfaceDraft | null {
  try {
    const raw = JSON.parse(readPreference(undefined, key) ?? "null");
    if (!raw || typeof raw.id !== "string" || !/^[a-zA-Z0-9_-]{1,80}$/.test(raw.id)
      || (publishedId !== undefined && raw.id !== publishedId)) return null;
    const parsed = parseDesignProposal(raw, true);
    return parsed ? { id: raw.id, ...parsed } : null;
  } catch {
    return null;
  }
}

export function storeInterfaceDraft(key: string, draft: InterfaceDraft): boolean {
  return writePreference(undefined, key, JSON.stringify(draft));
}

export function clearInterfaceDraft(key: string, id: string) {
  try {
    const raw = JSON.parse(readPreference(undefined, key) ?? "null");
    if (raw?.id === id) window.localStorage.removeItem(key);
  } catch {
    // A storage error must not interrupt publishing.
  }
}
