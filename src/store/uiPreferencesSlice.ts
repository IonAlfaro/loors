/** The preferences of the interface: mode, language and panels. */

import type { StateCreator } from "zustand";
import type { GraphStoreState } from "./useGraphStore";
import {
  panelStorageKey,
  readAppMode,
  readAutoSaveHarnesses,
  readLocale,
  readPanelOpen,
  writePreference,
} from "./uiPreferences.ts";

type UiPreferencesState = Pick<GraphStoreState,
  | "autoSaveHarnesses"
  | "setAutoSaveHarnesses"
  | "appMode"
  | "locale"
  | "leftPanelOpen"
  | "rightPanelOpen"
  | "rightPanelTab"
  | "dimResourceEdges"
  | "setAppMode"
  | "setLocale"
  | "setLeftPanelOpen"
  | "setRightPanelOpen"
  | "setRightPanelTab"
  | "setDimResourceEdges"
>;

export const createUiPreferencesSlice: StateCreator<GraphStoreState, [], [], UiPreferencesState> = (set, get) => {
  const initialAppMode = readAppMode();
  return {
    autoSaveHarnesses: readAutoSaveHarnesses(),
    setAutoSaveHarnesses: (enabled) => {
      writePreference(undefined, "loors_auto_save_harnesses", enabled ? "1" : "0");
      set({ autoSaveHarnesses: enabled });
    },
    appMode: initialAppMode,
    locale: readLocale(),
    leftPanelOpen: readPanelOpen(undefined, initialAppMode, "left"),
    rightPanelOpen: readPanelOpen(undefined, initialAppMode, "right"),
    rightPanelTab: "inspector",
    dimResourceEdges: true,
    setAppMode: (appMode) => {
      writePreference(undefined, "loors_app_mode", appMode);
      if (get().appMode !== appMode) {
        set({
          appMode,
          leftPanelOpen: readPanelOpen(undefined, appMode, "left"),
          rightPanelOpen: readPanelOpen(undefined, appMode, "right"),
        });
      }
    },
    setLocale: (locale) => {
      writePreference(undefined, "loors_locale", locale);
      set({ locale });
    },
    setLeftPanelOpen: (leftPanelOpen) => {
      writePreference(undefined, panelStorageKey(get().appMode, "left"), String(leftPanelOpen));
      set({ leftPanelOpen });
    },
    setRightPanelOpen: (rightPanelOpen) => {
      writePreference(undefined, panelStorageKey(get().appMode, "right"), String(rightPanelOpen));
      set({ rightPanelOpen });
    },
    setRightPanelTab: (rightPanelTab) => set({ rightPanelTab }),
    setDimResourceEdges: (dimResourceEdges) => set({ dimResourceEdges }),
  };
};
