import { useSyncExternalStore } from "react";

export type ThemePreference = "dark" | "light" | "system";
export type ResolvedTheme = "dark" | "light";

const STORAGE_KEY = "loors_theme";
const listeners = new Set<() => void>();
const systemQuery =
  typeof window !== "undefined" && window.matchMedia
    ? window.matchMedia("(prefers-color-scheme: light)")
    : null;

function readPreference(): ThemePreference {
  if (typeof window === "undefined") return "dark";
  const stored = window.localStorage.getItem(STORAGE_KEY);
  return stored === "light" || stored === "system" ? stored : "dark";
}

let preference: ThemePreference = readPreference();

function resolve(pref: ThemePreference): ResolvedTheme {
  if (pref === "system") return systemQuery?.matches ? "light" : "dark";
  return pref;
}

let snapshot = { preference, resolved: resolve(preference) };

function apply() {
  snapshot = { preference, resolved: resolve(preference) };
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = snapshot.resolved;
  }
  listeners.forEach((listener) => listener());
}

systemQuery?.addEventListener("change", () => {
  if (preference === "system") apply();
});

/** Applies the stored theme to <html>; call once before the first render. */
export function initTheme() {
  apply();
}

export function setThemePreference(next: ThemePreference) {
  preference = next;
  window.localStorage.setItem(STORAGE_KEY, next);
  apply();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useTheme() {
  const state = useSyncExternalStore(subscribe, () => snapshot);
  return { ...state, setPreference: setThemePreference };
}
