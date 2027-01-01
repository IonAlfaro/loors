/** The editable chat interface supplied with the collaborative writing template. */
import type { LoorsFlowNode } from "../../types/graph";
import type { Locale } from "../../translations/translate";
import type { MiniApp, MiniAppDesign } from "./model";

export function migrateWritingWorkshopDirectory(app: MiniApp): MiniApp {
  const chat = app.design.widgets.find((widget) => widget.id === "workshop-chat");
  if (!chat || app.design.widgets.some((widget) => widget.id === "workshop-directory")) return app;
  return { ...app, design: { ...app.design, widgets: [
    { id: "workshop-directory", kind: "directory", label: "Carpeta del libro", input: chat.input,
      output: "", field: "", latitude: "", longitude: "", wide: true, directoryRequired: true,
      bounds: { x: 0, y: 0, width: 700, height: 100, unit: "px" } },
    ...app.design.widgets.map((widget) => widget.bounds
      ? { ...widget, bounds: { ...widget.bounds, y: widget.bounds.y + 116 } } : widget),
  ] } };
}

export function writingWorkshopDesign(nodes: LoorsFlowNode[], locale: Locale): MiniAppDesign | undefined {
  if (!nodes.some((node) => node.id === "input" && node.data.kind === "task_input")
    || !nodes.some((node) => node.id === "workshopOutput" && node.data.kind === "output")
    || !nodes.some((node) => node.id === "workshopPresenter" && node.data.kind === "agent")) return;
  const es = locale === "es";
  const base = { field: "", latitude: "", longitude: "", wide: true };
  return {
    version: 1,
    icon: "book",
    inputs: [{ id: "workshop-input", nodeId: "input", label: es ? "Turno del autor" : "Author turn" }],
    outputs: [{ id: "workshop-output", nodeId: "workshopOutput", label: es ? "Respuesta" : "Response",
      format: "text", template: "{{node:workshopPresenter}}" }],
    widgets: [
      { ...base, id: "workshop-directory", kind: "directory", label: es ? "Carpeta del libro" : "Book folder",
        input: "workshop-input", output: "", directoryRequired: true,
        bounds: { x: 0, y: 0, width: 700, height: 100, unit: "px" } },
      { ...base, id: "workshop-guide", kind: "text", label: es ? "Tu taller" : "Your workshop", input: "", output: "",
        content: es
          ? "Comparte una idea, elige una propuesta o pide cambios. Puedes continuar con los personajes, la escaleta, la voz y las escenas."
          : "Share an idea, choose a proposal or request changes. Continue with characters, outline, voice and scenes.",
        bounds: { x: 0, y: 116, width: 700, height: 105, unit: "px" } },
      { ...base, id: "workshop-chat", kind: "chat", label: es ? "Taller de escritura" : "Writing workshop",
        input: "workshop-input", output: "workshop-output",
        bounds: { x: 0, y: 237, width: 700, height: 440, unit: "px" } },
    ],
  };
}
