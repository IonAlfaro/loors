/** Where the interface starts, and what a desktop app must not do like a web page. */

import React from "react";
import ReactDOM from "react-dom/client";
import { PanelRoot } from "./components/PanelRoot";
import "@fontsource-variable/jetbrains-mono";
import "@fontsource-variable/roboto-flex";
import "./index.css";
import { initTheme } from "./lib/theme";
import { installPopoverFit } from "./lib/popoverFit";

import { isTauriDesktop, recordDiagnostic } from "./lib/bridge";

window.addEventListener("error", (event) => {
  const location = event.filename ? new URL(event.filename, window.location.href).pathname.split("/").pop() : "";
  recordDiagnostic("ERROR", `Unhandled webview error ${location || ""}:${event.lineno || 0}`);
}, true);
window.addEventListener("unhandledrejection", () => {
  recordDiagnostic("ERROR", "Unhandled webview promise rejection");
});
recordDiagnostic("INFO", "Webview starting");
initTheme();
installPopoverFit();

// The desktop app is not a web page: hide the WebView's own right-click menu (Back, Reload,
// Inspect…). Keep it where it is useful: editable fields (cut/copy/paste), selected text
// (copy), and every dev build (Inspect).
if (isTauriDesktop() && import.meta.env.PROD) {
  window.addEventListener("contextmenu", (event) => {
    const el = event.target instanceof Element ? event.target : null;
    if (el?.closest("input, textarea, [contenteditable=''], [contenteditable='true']")) return;
    if (window.getSelection()?.toString()) return;
    event.preventDefault();
  });
}

// Nor does it zoom like one: Ctrl+wheel, a touchpad pinch and Ctrl +/-/0 would scale the whole
// interface. The Studio canvas handles its own wheel before this.
if (isTauriDesktop()) {
  window.addEventListener("wheel", (event) => {
    if (event.ctrlKey) event.preventDefault();
  }, { passive: false });
  window.addEventListener("keydown", (event) => {
    if ((event.ctrlKey || event.metaKey) && !event.altKey && ["+", "-", "=", "_", "0"].includes(event.key)) event.preventDefault();
  });
  window.addEventListener("gesturestart", (event) => event.preventDefault());
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <PanelRoot />
  </React.StrictMode>
);
