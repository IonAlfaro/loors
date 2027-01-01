/** Saved workflow shortcuts kept in this Loors client. */

import { create } from "zustand";
import { readPreference, writePreference } from "./uiPreferences";
import type { SavedWorkflowEntry } from "../lib/openLibraryWorkflow";

const STORAGE_KEY = "loors_workflow_pins_v1";

function readPins(): SavedWorkflowEntry[] {
  try {
    const saved: unknown = JSON.parse(readPreference(undefined, STORAGE_KEY) ?? "[]");
    return Array.isArray(saved)
      ? saved.filter((entry) => entry && typeof entry.name === "string" && typeof entry.path === "string")
      : [];
  } catch {
    return [];
  }
}

export const useWorkflowShortcuts = create<{
  pins: SavedWorkflowEntry[];
  setPinned: (entry: SavedWorkflowEntry, pinned: boolean) => boolean;
}>((set, get) => ({
  pins: readPins(),
  setPinned: (entry, pinned) => {
    const current = get().pins;
    const others = current.filter(({ path }) => path !== entry.path);
    if (pinned === (others.length !== current.length)) return true;
    const pins = pinned ? [...others, entry] : others;
    if (!writePreference(undefined, STORAGE_KEY, JSON.stringify(pins))) return false;
    set({ pins });
    return true;
  },
}));
