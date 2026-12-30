/** The settings a step starts with, in the user's language: the texts reach the model, so they match it. */

import type { LoorsNodeKind } from "../graph";
import type { Locale } from "../../translations/translate.ts";
import { NODE_BLUEPRINTS } from "./blueprints.ts";

const SPANISH: Partial<Record<LoorsNodeKind, Record<string, unknown>>> = {
  trigger: { payloadTemplate: "Evento recibido en Trigger." },
  skill: { description: "Reglas e instrucciones especializadas para el agente" },
  loop_guard: { feedbackTemplate: "Los tests fallaron. Corrige el código usando este error:\n{{stderr}}" },
  context_compactor: {
    template: "Objetivo: {{prompt}}\nIteración: {{iteration}}\nÚltimo error:\n{{stderr}}\nDiff actual:\n{{git_diff}}",
  },
  human_gate: { message: "Revisa el diff generado. ¿Aprobamos los cambios o pedimos ajustes?" },
  memory_file: {
    template: "## Iteración {{iteration}}\n- Resultado: {{agent_output}}\n- Evaluación: {{judge_reason}}\n",
  },
  llm_judge: {
    rubric: "Evalúa si los cambios cumplen el objetivo, pasan los tests y mejoran el proyecto sin regresiones.",
    inputTemplate: "Objetivo: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemoria:\n{{memory}}",
  },
  llm_dispatcher: {
    instructions: "Analiza la entrada y elige exactamente una ruta según la descripción de cada departamento o categoría.",
    routes: [
      { id: "route_a", label: "Ruta A", description: "Primera categoría o departamento" },
      { id: "route_b", label: "Ruta B", description: "Segunda categoría o departamento" },
      { id: "route_c", label: "Ruta C", description: "Tercera categoría o departamento" },
    ],
  },
  http_request: { url: "https://tu-empresa.atlassian.net/rest/api/3/issue/PROJ-123" },
  create_excel: { path: "datos.xlsx" },
  excel_rows: { path: "registro.xlsx" },
  create_csv: { path: "datos.csv" },
  create_word: { path: "informe.docx" },
  create_pdf: { path: "informe.pdf" },
};

export function startingConfig(kind: LoorsNodeKind, locale: Locale): Record<string, unknown> {
  return { ...NODE_BLUEPRINTS[kind].defaultConfig, ...(locale === "es" ? SPANISH[kind] : undefined) };
}
