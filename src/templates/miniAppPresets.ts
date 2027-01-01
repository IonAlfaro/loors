/** Starter miniapp documents built from the same components as user-created designs. */

import type { MiniAppDesign } from "../app/miniapps/model";
import type { Locale } from "../translations/translate";

type Copy = {
  name: string;
  ports?: Record<string, string>;
  widgets?: Record<string, { label?: string; content?: string }>;
};

export interface MiniAppPreset {
  design: MiniAppDesign;
  copy: Record<Locale, Copy>;
}

const widgetDefaults = { field: "", latitude: "", longitude: "", wide: true };

export const cvStudioInterface: MiniAppPreset = {
  design: {
    version: 1,
    icon: "folder",
    inputs: [{ id: "cv-input", nodeId: "input", label: "Request" }],
    outputs: [{ id: "cv-output", nodeId: "cvOutput", label: "CV", format: "text", template: "{{node:cvWriter}}" }],
    widgets: [
      { ...widgetDefaults, id: "cv-chat", kind: "chat", label: "CV assistant", input: "cv-input", output: "cv-output",
        bounds: { x: 0, y: 0, width: 420, height: 560, unit: "px" } },
      { ...widgetDefaults, id: "cv-pdf", kind: "pdf", label: "PDF", input: "", output: "", content: "cv-studio/cv.pdf",
        bounds: { x: 436, y: 0, width: 560, height: 560, unit: "px" } },
    ],
  },
  copy: {
    en: { name: "CV Studio" },
    es: { name: "Estudio de CV", ports: { "cv-input": "Solicitud" }, widgets: { "cv-chat": { label: "Asistente de CV" } } },
  },
};

export const writingWorkshopInterface: MiniAppPreset = {
  design: {
    version: 1,
    icon: "book",
    inputs: [{ id: "workshop-input", nodeId: "input", label: "Author turn" }],
    outputs: [{ id: "workshop-output", nodeId: "workshopOutput", label: "Response",
      format: "text", template: "{{node:workshopPresenter}}" }],
    widgets: [
      { ...widgetDefaults, id: "workshop-directory", kind: "directory", label: "Book folder", input: "workshop-input",
        output: "", directoryRequired: true, bounds: { x: 0, y: 0, width: 700, height: 100, unit: "px" } },
      { ...widgetDefaults, id: "workshop-guide", kind: "text", label: "Your workshop", input: "", output: "",
        content: "Share an idea, choose a proposal or request changes. Continue with characters, outline, voice and scenes.",
        bounds: { x: 0, y: 116, width: 700, height: 92, unit: "px" } },
      { ...widgetDefaults, id: "workshop-chat", kind: "chat", label: "Writing workshop", input: "workshop-input",
        output: "workshop-output", bounds: { x: 0, y: 224, width: 700, height: 380, unit: "px" } },
    ],
  },
  copy: {
    en: { name: "Writing workshop" },
    es: {
      name: "Taller de escritura",
      ports: { "workshop-input": "Turno del autor", "workshop-output": "Respuesta" },
      widgets: {
        "workshop-directory": { label: "Carpeta del libro" },
        "workshop-guide": {
          label: "Tu taller",
          content: "Comparte una idea, elige una propuesta o pide cambios. Puedes continuar con los personajes, la escaleta, la voz y las escenas.",
        },
        "workshop-chat": { label: "Taller de escritura" },
      },
    },
  },
};
