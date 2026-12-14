import { useSyncExternalStore } from "react";
import terminalCss from "../styles/themes/terminal.css?inline";

export type ThemePreference = "dark" | "light" | "system";
export type ResolvedTheme = "dark" | "light";
/** The look on top of the palette: the calm default or the original terminal one. */
export type UiStyle = "modern" | "terminal";

const STORAGE_KEY = "loors_theme";
const STYLE_KEY = "loors_ui_style";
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

function readStyle(): UiStyle {
  if (typeof window === "undefined") return "modern";
  return window.localStorage.getItem(STYLE_KEY) === "terminal" ? "terminal" : "modern";
}

let preference: ThemePreference = readPreference();
let uiStyle: UiStyle = readStyle();

function resolve(pref: ThemePreference): ResolvedTheme {
  if (pref === "system") return systemQuery?.matches ? "light" : "dark";
  return pref;
}

let snapshot = { preference, resolved: resolve(preference), uiStyle };

/** The terminal stylesheet goes last in <head>, so it overrides the default style. */
function applyStyle() {
  const id = "loors-terminal-style";
  const existing = document.getElementById(id);
  if (uiStyle === "terminal" && !existing) {
    const style = document.createElement("style");
    style.id = id;
    // The packaged app puts a nonce on the page's own <style> and in the CSP, and a CSP with a nonce
    // ignores 'unsafe-inline': without the same nonce this sheet is blocked (it works in `tauri dev`).
    const nonce = document.querySelector<HTMLStyleElement>("style[nonce]")?.nonce;
    if (nonce) style.nonce = nonce;
    style.textContent = terminalCss;
    document.head.appendChild(style);
  } else if (uiStyle !== "terminal") {
    existing?.remove();
  }
  document.documentElement.dataset.ui = uiStyle;
}

function apply() {
  snapshot = { preference, resolved: resolve(preference), uiStyle };
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = snapshot.resolved;
    applyStyle();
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

export function setUiStyle(next: UiStyle) {
  uiStyle = next;
  window.localStorage.setItem(STYLE_KEY, next);
  apply();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useTheme() {
  const state = useSyncExternalStore(subscribe, () => snapshot);
  return { ...state, setPreference: setThemePreference, setUiStyle };
}
