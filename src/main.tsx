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

// Suppress the host's context menu everywhere in Loors and let the event reach our own menus.
window.addEventListener("contextmenu", (event) => event.preventDefault(), { capture: true });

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
