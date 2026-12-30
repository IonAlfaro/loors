/** Reads and writes the preferences of the interface kept in this browser. */

export type UiAppMode = "agent" | "harness";
export type PanelSide = "left" | "right";

export interface PreferenceStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function browserStorage(): PreferenceStorage | undefined {
  try {
    return typeof window === "undefined" ? undefined : window.localStorage;
  } catch {
    return undefined;
  }
}

export function readPreference(storage: PreferenceStorage | undefined = browserStorage(), key: string): string | null {
  try {
    return storage?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

export function writePreference(storage: PreferenceStorage | undefined = browserStorage(), key: string, value: string): boolean {
  try {
    storage?.setItem(key, value);
    return Boolean(storage);
  } catch {
    return false;
  }
}

export function panelStorageKey(mode: UiAppMode, side: PanelSide): string {
  return `loors_${mode}_${side}_open`;
}

export function readPanelOpen(
  storage: PreferenceStorage | undefined = browserStorage(),
  mode: UiAppMode,
  side: PanelSide,
): boolean {
  const saved = readPreference(storage, panelStorageKey(mode, side));
  return saved === null ? side === "left" || mode === "harness" : saved === "true";
}

export function readAppMode(storage: PreferenceStorage | undefined = browserStorage()): UiAppMode {
  return readPreference(storage, "loors_app_mode") === "harness" ? "harness" : "agent";
}

export function readLocale(storage: PreferenceStorage | undefined = browserStorage()): "en" | "es" {
  return readPreference(storage, "loors_locale") === "es" ? "es" : "en";
}

export function readAutoSaveHarnesses(storage: PreferenceStorage | undefined = browserStorage()): boolean {
  return readPreference(storage, "loors_auto_save_harnesses") !== "0";
}

export function readActiveModelPath(storage: PreferenceStorage | undefined = browserStorage()): string {
  return readPreference(storage, "loors_active_model_path") ?? "";
}
