/** Connections between a miniapp component port and a workflow node. */

import type { LoorsFlowEdge, LoorsFlowNode } from "../../types/graph";
import { newInterfaceId } from "./interfaceCatalog";
import { acceptsOutput, needsRows, type MiniAppDesign, type MiniAppOutput, type MiniAppWidget } from "./model";

export function addWorkflowPort(
  design: MiniAppDesign,
  node: LoorsFlowNode | undefined,
  edges: LoorsFlowEdge[],
  format: MiniAppOutput["format"] = "text",
): MiniAppDesign {
  if (!node) return design;
  const port = { id: newInterfaceId(), label: node.data.title, nodeId: node.id };
  if (node.data.kind === "output") {
    if (design.outputs.some((output) => output.nodeId === node.id) || design.outputs.length >= 12) return design;
    const upstream = edges.filter(({ target, targetHandle }) => target === node.id && !targetHandle?.endsWith("_ref"));
    const template = upstream.length === 1 ? `{{node:${upstream[0].source}}}` : "{{agent_output}}";
    return { ...design, outputs: [...design.outputs, { ...port, format, template }] };
  }
  if (design.inputs.some((input) => input.nodeId === node.id) || design.inputs.length >= 12) return design;
  return { ...design, inputs: [...design.inputs, port] };
}

export function connectWidget(
  design: MiniAppDesign,
  widget: MiniAppWidget,
  direction: "input" | "output",
  value: string,
  nodes: LoorsFlowNode[],
  edges: LoorsFlowEdge[],
): MiniAppDesign {
  const key = direction === "input" ? "inputs" : "outputs";
  const isNode = value.startsWith("node:");
  const picked = value.slice(5);
  const next = isNode
    ? addWorkflowPort(design, nodes.find(({ id }) => id === picked), edges, needsRows(widget.kind) || widget.kind === "metric" ? "json" : "text")
    : design;
  const port = isNode ? next[key].find(({ nodeId }) => nodeId === picked) : next[key].find(({ id }) => id === picked);
  if (isNode && !port) return design;
  const output = direction === "output" && next.outputs.find(({ id }) => id === port?.id);
  if (output && !acceptsOutput(widget, output.format)) return design;
  return {
    ...next,
    widgets: next.widgets.map((item) => item.id === widget.id ? { ...item, [direction]: port?.id ?? "" } : item),
  };
}
