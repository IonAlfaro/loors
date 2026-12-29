import {
  NODE_BLUEPRINTS,
  type LoorsFlowEdge,
  type LoorsFlowNode,
  type LoorsNodeKind,
} from "../types/graph.ts";

/** Times a step starts again when the model server drops, is busy or answers nothing. */
const AGENT_RETRIES = 5;

const COLUMN = 310;
const ROW = 235;

export function node(
  id: string,
  kind: LoorsNodeKind,
  title: string,
  column: number,
  row: number,
  config: Record<string, unknown> = {},
): LoorsFlowNode {
  return {
    id,
    type: "loorsNode",
    position: { x: 40 + column * COLUMN, y: 160 + row * ROW },
    data: {
      kind,
      title,
      status: "idle",
      // Every step can run again after the app or the computer restarts.
      config: { ...NODE_BLUEPRINTS[kind].defaultConfig, resumeSafe: true, ...config },
    },
  };
}

/** Moves a phase of a long workflow back to the left, `rows` further down, so the canvas reads like a page. */
export function moveBlock(nodes: LoorsFlowNode[], belongs: (column: number, row: number) => boolean, columns: number, rows: number) {
  for (const { position } of nodes) {
    if (!belongs((position.x - 40) / COLUMN, (position.y - 160) / ROW)) continue;
    position.x -= columns * COLUMN;
    position.y += rows * ROW;
  }
}

export function edge(source: string, target: string, sourceHandle = "exec", targetHandle = "exec"): LoorsFlowEdge {
  return { id: `${source}-${sourceHandle}-${target}`, source, target, sourceHandle, targetHandle };
}

/** An agent that starts with a clean conversation and only what its prompt gives it. */
export function agent(
  id: string,
  title: string,
  column: number,
  row: number,
  config: { systemPrompt: string; tools: string[]; promptTemplate?: string; reasoningEffort?: string; allowLocalPages?: boolean },
): LoorsFlowNode {
  return node(id, "agent", title, column, row, { maxSteps: 0, retries: AGENT_RETRIES, ...config });
}

/** The model edge of every agent in the graph. */
export function modelEdges(nodes: LoorsFlowNode[]): LoorsFlowEdge[] {
  return nodes.filter((n) => n.data.kind === "agent").map((n) => ({
    ...edge("model", n.id, "model_ref", "model_ref"),
    style: { stroke: "#a855f7", strokeDasharray: "5 4" },
  }));
}

/**
 * Checks the JSON answer of `source` in the node `id`. An answer that does not fit goes to a
 * small agent that only repairs the JSON, which costs far less than doing the work again.
 */
export function jsonAnswer(opts: {
  source: string;
  id: string;
  title: string;
  column: number;
  row: number;
  requiredKeys: string;
  /** Path that must hold a value, such as the first item of a list. */
  requiredPath?: string;
  shape: string;
  /** for_each whose items each get their own repairs. */
  resetEach?: string;
  /** Node that goes on when the answer cannot be repaired. */
  giveUp: string;
}): { nodes: LoorsFlowNode[]; edges: LoorsFlowEdge[] } {
  const { source, id, title, column, row } = opts;
  const guard = `${id}Retry`;
  const fix = `${id}Fix`;
  return {
    nodes: [
      node(id, "json_validator", title, column, row, {
        requiredKeys: opts.requiredKeys,
        ...(opts.requiredPath
          ? { rules: JSON.stringify([{ check: "required", field: opts.requiredPath }]) }
          : {}),
      }),
      node(guard, "loop_guard", "Repair the answer?", column, row + 1, {
        maxIterations: 3,
        feedbackTemplate: "{{stderr}}",
        ...(opts.resetEach ? { resetEach: opts.resetEach } : {}),
      }),
      agent(fix, "Repair the JSON", column, row + 2, {
        tools: [],
        reasoningEffort: "low",
        systemPrompt:
          "You turn an answer into the JSON its reader needs. Keep all of its content and its language; never invent content that is not there and never claim that something is complete when the answer does not say so. Reply with the JSON only: no comments, no code fence. Escape quotes and line breaks inside strings.",
        promptTemplate: `The JSON must have this shape:\n${opts.shape}\n\nWhat is wrong with the answer: {{stderr|chars=2000}}\n\nThe answer:\n{{agent_output}}`,
      }),
    ],
    edges: [
      edge(source, id),
      edge(id, guard, "invalid"),
      edge(guard, fix, "retry"),
      edge(guard, opts.giveUp, "exhausted"),
      edge(fix, id),
    ],
  };
}
