/** Initial interface for the CV workflow. */
import type { LoorsFlowNode } from "../../types/graph";
import type { Locale } from "../../translations/translate";
import type { MiniApp, MiniAppDesign } from "./model";

export function migrateCvPdfViewer(app: MiniApp): MiniApp {
  if (!app.design.widgets.some((widget) => widget.id === "cv-document")
    || app.design.widgets.some((widget) => widget.id === "cv-pdf")) return app;
  return { ...app, design: { ...app.design, widgets: [...app.design.widgets, {
    id: "cv-pdf", kind: "pdf", label: "PDF", input: "", output: "", field: "",
    latitude: "", longitude: "", wide: true, content: "cv-studio/cv.pdf",
    bounds: { x: 436, y: 576, width: 560, height: 560, unit: "px" },
  }] } };
}

export function cvStudioDesign(nodes: LoorsFlowNode[], locale: Locale): MiniAppDesign | undefined {
  if (!nodes.some((node) => node.id === "cvWriter" && node.data.kind === "agent")
    || !nodes.some((node) => node.id === "cvOutput" && node.data.kind === "output")) return;
  const spanish = locale === "es";
  const base = { field: "", latitude: "", longitude: "", wide: true };
  return {
    version: 1,
    icon: "folder",
    inputs: [{ id: "cv-input", nodeId: "input", label: spanish ? "Solicitud" : "Request" }],
    outputs: [{ id: "cv-output", nodeId: "cvOutput", label: spanish ? "CV" : "CV",
      format: "text", template: "{{node:cvWriter}}" }],
    widgets: [
      { ...base, id: "cv-chat", kind: "chat", label: spanish ? "Asistente de CV" : "CV assistant",
        input: "cv-input", output: "cv-output", bounds: { x: 0, y: 0, width: 420, height: 560, unit: "px" } },
      { ...base, id: "cv-document", kind: "text", label: spanish ? "Documento CV" : "CV document",
        input: "cv-input", output: "cv-output", bounds: { x: 436, y: 0, width: 560, height: 560, unit: "px" } },
      { ...base, id: "cv-pdf", kind: "pdf", label: "PDF", input: "", output: "", content: "cv-studio/cv.pdf",
        bounds: { x: 436, y: 576, width: 560, height: 560, unit: "px" } },
    ],
  };
}
