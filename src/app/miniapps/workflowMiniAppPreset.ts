/** Resolves an explicitly selected workflow template to an editable miniapp draft. */

import { HARNESS_TEMPLATES } from "../../templates/harnesses.ts";
import type { Locale } from "../../translations/translate";
import type { LoorsFlowNode } from "../../types/graph";

export function workflowMiniAppPreset(nodes: LoorsFlowNode[], locale: Locale) {
  const starter = nodes.find(({ data }) => (data.kind === "task_input" || data.kind === "trigger")
    && typeof data.config.miniAppTemplateId === "string");
  if (!starter) return;
  const preset = HARNESS_TEMPLATES.find(({ id }) => id === starter.data.config.miniAppTemplateId)?.miniApp;
  if (!preset) return;

  const { name, ports, widgets } = preset.copy[locale];
  const design = structuredClone(preset.design);
  for (const port of [...design.inputs, ...design.outputs]) {
    if (ports?.[port.id]) port.label = ports[port.id];
  }
  design.widgets = design.widgets.map((widget) => ({ ...widget, ...widgets?.[widget.id] }));
  return { name, design };
}
