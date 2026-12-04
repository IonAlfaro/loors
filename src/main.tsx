import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import { initTheme } from "./lib/theme";

import { recordDiagnostic } from "./lib/bridge";

window.addEventListener("error", (event) => {
  const location = event.filename ? new URL(event.filename, window.location.href).pathname.split("/").pop() : "";
  recordDiagnostic("ERROR", `Unhandled webview error ${location || ""}:${event.lineno || 0}`);
}, true);
window.addEventListener("unhandledrejection", () => {
  recordDiagnostic("ERROR", "Unhandled webview promise rejection");
});
recordDiagnostic("INFO", "Webview starting");
initTheme();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
