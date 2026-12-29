import type { Locale } from "../translations/translate.ts";
import { getDispatcherRoutes, NODE_BLUEPRINTS, type LoorsFlowEdge, type LoorsFlowNode, type LoorsNodeKind, type PortKind, type PortSpec } from "../types/graph";

export const PORT_COLORS: Record<PortKind, string> = {
  exec: "var(--node-flow)",
  model: "var(--node-model)",
  skill: "var(--node-skill)",
  mcp: "var(--node-mcp)",
  data: "var(--node-receive)",
  true: "var(--node-yes)",
  false: "var(--node-no)",
  retry: "var(--node-yes)",
};

const OPTIONAL_INPUTS = new Set(["skill_ref", "mcp_ref", "knowledge_ref", "workspace_ref"]);

/**
 * Ports to draw for a node. `expanded: false` also hides resource inputs that nothing uses.
 * Entry and output nodes never show an unused Error port (nor Task Input an unused Flow input).
 */
export function getVisibleNodePorts(
  id: string,
  data: LoorsFlowNode["data"],
  edges: LoorsFlowEdge[],
  { expanded = true }: { expanded?: boolean } = {},
) {
  const ports = allVisiblePorts(id, data, edges);
  const wired = (side: "source" | "target", port: string) => edges.some((edge) =>
    edge[side] === id && (edge[side === "source" ? "sourceHandle" : "targetHandle"] ?? "exec") === port);
  const terminal = data.kind === "task_input" || data.kind === "trigger" || data.kind === "output";
  return {
    inputs: ports.inputs.filter((port) => {
      if (data.kind === "task_input" && port.id === "exec") return wired("target", port.id);
      return expanded || !OPTIONAL_INPUTS.has(port.id) || wired("target", port.id);
    }),
    outputs: ports.outputs.filter((port) => !terminal || port.id !== "error" || wired("source", port.id)),
  };
}

function allVisiblePorts(id: string, data: LoorsFlowNode["data"], edges: LoorsFlowEdge[]) {
  const { inputs, outputs } = NODE_BLUEPRINTS[data.kind];
  const withImplicitError = (visibleInputs: PortSpec[], visibleOutputs: PortSpec[]) => {
    const hasFlowPort = visibleInputs.some((port) => port.id === "exec") || visibleOutputs.some((port) => port.id === "exec");
    return hasFlowPort && !visibleOutputs.some((port) => port.id === "error")
      ? [...visibleOutputs, { id: "error", label: "error", kind: "false" as const }]
      : visibleOutputs;
  };
  if (data.kind === "llm_dispatcher") {
    const dynamicOutputs: PortSpec[] = [
      ...getDispatcherRoutes(data.config).map((route) => ({
        id: route.id,
        label: route.label || route.id,
        kind: "true" as const,
      })),
      { id: "fallback", label: "Fallback", kind: "false" as const },
    ];
    return { inputs, outputs: withImplicitError(inputs, dynamicOutputs) };
  }
  if (data.kind !== "workspace" && data.kind !== "knowledge_rag") return { inputs, outputs: withImplicitError(inputs, outputs) };
  const usesInlineFlow = data.config.inlineExec === true || edges.some((edge) =>
    (edge.source === id && (edge.sourceHandle ?? "exec") === "exec") ||
    (edge.target === id && (edge.targetHandle ?? "exec") === "exec"),
  );
  if (!usesInlineFlow) {
    return { inputs: inputs.filter((port) => port.kind !== "exec"), outputs: outputs.filter((port) => port.kind !== "exec") };
  }
  return { inputs, outputs: withImplicitError(inputs, outputs) };
}

export function arePortsCompatible(source: string | null | undefined, target: string | null | undefined) {
  return source === target || (!source?.endsWith("_ref") && !target?.endsWith("_ref"));
}

export function getPortLabel(port: PortSpec, locale: Locale, nodeKind?: LoorsNodeKind) {
  const labels: Record<string, [string, string]> = {
    exec: ["Flow", "Flujo"],
    model_ref: ["Model", "Modelo"],
    skill_ref: ["Skill", "Skill"],
    mcp_ref: ["MCP", "MCP"],
    knowledge_ref: ["Knowledge", "Conocimiento"],
    workspace_ref: ["Project", "Proyecto"],
    retry: ["Retry", "Reintentar"],
    feedback: ["Feedback", "Comentarios"],
    true: ["True", "Verdadero"],
    false: ["False", "Falso"],
    exhausted: ["Limit reached", "Límite alcanzado"],
    stalled: ["Stalled", "Estancado"],
    approved: ["Approved", "Aprobado"],
    rejected: ["Returned with feedback", "Devuelto con comentarios"],
    ok: ["Success", "Éxito"],
    error: ["Error", "Error"],
    each: ["For each item", "Por cada elemento"],
    done: ["Finished", "Al terminar"],
    valid: ["Valid", "Válido"],
    invalid: ["Invalid", "No válido"],
    branch_a: ["Branch A", "Rama A"],
    branch_b: ["Branch B", "Rama B"],
    merged: ["Merged", "Unión"],
    fallback: ["Fallback / Other", "Otra / Fallback"],
  };
  const label = nodeKind === "parallel_map" && port.id === "each" ? ["Each attempt", "Cada intento"]
    : nodeKind === "parallel_map" && port.id === "merged" ? ["All attempts done", "Intentos terminados"]
    : nodeKind === "select" && port.id === "exec" ? ["Chosen", "Elegido"]
    : nodeKind === "select" && port.id === "none" ? ["None qualified", "Ninguno cumple"]
    : nodeKind === "verifier" && port.id === "pass" ? ["Verified", "Verificado"]
    : nodeKind === "verifier" && port.id === "fail" ? ["Not verified", "No verificado"]
    : nodeKind === "verifier" && port.id === "violation" ? ["Rule violation", "Infracción de regla"]
    : nodeKind === "llm_judge" && port.id === "pass" ? ["Passed", "Aprobado"]
    : nodeKind === "llm_judge" && port.id === "fail" ? ["Failed", "No aprobado"]
    : labels[port.id];
  return label?.[locale === "es" ? 1 : 0] ?? port.label;
}
